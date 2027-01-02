//! A file's life here: opened, asked about, saved, laid out, closed.

use super::*;

/// What a formatter changed in a text of `len` characters with no final
/// newline, without the one it gave it.
fn laid_unterminated(mut splices: Vec<crate::workers::format::Splice>, len: usize) -> crate::workers::format::Laid {
    use crate::workers::format::Laid;
    if let Some(last) = splices.iter_mut().filter(|splice| splice.end == len).max_by_key(|splice| splice.start) {
        last.text.truncate(last.text.trim_end_matches(['\n', '\r']).len());
    }
    splices.retain(|splice| splice.start < splice.end || !splice.text.is_empty());
    match splices.is_empty() {
        true => Laid::Unchanged,
        false => Laid::Edits(splices),
    }
}

impl AppState {
    /// Open a file, or show a folder. One already open by this name is brought
    /// forward here and now; anything else is asked about on a thread, since a
    /// disk may not answer, and comes back to [`AppState::path_found`].
    pub(super) fn open_path(&mut self, path: PathBuf, w: &Workers) {
        // Never into the settings window: it is a page about the editor, with
        // no tab bar for a file to land in. Every route a file arrives by —
        // a click in the page, a drop, another process handing us one — comes
        // through here, so this is the one place that has to know it.
        if self.win().settings.is_some()
            && let Some(to) = self.work_window()
        {
            self.window = to;
            self.should_raise = Some(to);
        }
        if let Some(doc) = self.doc_by_path(&path) {
            self.show_open_doc(doc);
            return;
        }
        let window = self.window;
        let waiting = self.opening.entry(path.clone()).or_default();
        let first = waiting.is_empty();
        let is_on_its_way = waiting.contains(&window);
        if !is_on_its_way {
            waiting.push(window);
        }
        if is_on_its_way {
            // Asked for again, which only a person does: to be worked in.
            self.win_mut().pane = Pane::Editor;
            self.win_mut().forget_slot(|what| matches!(what, Restored::Path(at) if *at == path));
        }
        if first {
            w.ipc.open(path);
        }
    }

    /// Bring a document forward in this window, in the tab it has here or a new
    /// one: a second view onto the one rope, never a second read of the file.
    fn show_open_doc(&mut self, doc: DocId) {
        // A file opened is a file to work in, by whatever route — a double
        // click, a new file, a drop. Left in the tree, the next Ctrl+V pastes
        // files into the project and Delete deletes one.
        self.win_mut().pane = Pane::Editor;
        match self.tab_of_doc(doc) {
            Some(index) => self.win_mut().active_tab = Some(index),
            None => self.open_doc_tab(doc),
        }
    }

    /// What a path that was asked for turned out to be. Whether it is open here
    /// already is settled now, by its real name and before anything is read:
    /// one file, one buffer, whatever it was asked for by.
    pub(super) fn path_found(&mut self, asked: PathBuf, path: PathBuf, folder: bool, elsewhere: bool, w: &Workers) {
        if self.has_left(&asked) {
            return;
        }
        let here = self.window;
        if folder {
            // Added beside what is on show, never instead of it. A folder
            // arrives here by being dropped on the window, opened from a file
            // manager, or handed over by another process, and every one of
            // those is "and this one too".
            let waiting = self.opening.get(&asked).cloned().unwrap_or_default();
            // Text the session held for a file whose name a folder has now.
            let text = self.restoring.remove(&asked);
            self.abandon_open(&asked);
            if let Some(Unsaved { text, .. }) = text {
                self.window = waiting.first().copied().filter(|id| self.win_by(*id).is_some()).unwrap_or(here);
                self.apply(Action::RestoreBuffer { path: None, text, disk: None }, w);
            }
            for window in waiting {
                self.show_tree_root_in(window, path.clone(), w);
            }
            self.window = here;
            return;
        }
        // Asked for by its own name as well, and on its way under that one.
        let under_way = asked != path && self.opening.contains_key(&path);
        if asked != path {
            self.rename_pending(&asked, &path);
        }
        for window in self.opening.get(&path).cloned().unwrap_or_default() {
            // One the session brings back was not asked for now, and the person may be in the tree.
            if let Some(win) = self.win_by_mut(window)
                && !win.pending_order.iter().any(|slot| matches!(&slot.what, Restored::Path(at) if *at == path))
            {
                win.pane = Pane::Editor;
            }
        }
        if let Some(doc) = self.doc_by_path(&path) {
            for window in self.opening.remove(&path).unwrap_or_default() {
                if self.win_by(window).is_some() {
                    self.window = window;
                    self.show_open_doc(doc);
                }
            }
            self.resolve_pending_goto();
            // Text kept for it under another of its names is nowhere else.
            let kept = self.restoring.remove(&path).filter(|kept| self.docs.get(doc).is_some_and(|doc| doc.text != kept.text.as_str()));
            self.abandon_open(&path);
            if let Some(Unsaved { text, .. }) = kept {
                self.apply(Action::RestoreBuffer { path: None, text, disk: None }, w);
            }
            self.window = here;
            return;
        }
        if !under_way {
            self.path_claimed(path, elsewhere, w);
        }
    }

    /// Whether this is about a file that moved on while it was being opened, and
    /// nobody has asked for the old name since. Answered once.
    pub(super) fn has_left(&mut self, path: &Path) -> bool {
        self.left.remove(path) && !self.opening.contains_key(path)
    }

    /// The files on their way in that moved are asked for where they are now.
    pub(super) fn openings_moved(&mut self, moved: &impl Fn(&Path) -> Option<PathBuf>, w: &Workers) {
        let paths: Vec<PathBuf> = self.opening.keys().cloned().collect();
        for old in paths {
            let Some(new) = moved(&old) else { continue };
            self.rename_pending(&old, &new);
            w.ipc.retract(old.clone());
            w.ipc.open(new);
            self.left.insert(old);
        }
    }

    /// Put what is waiting for a file under its real name.
    fn rename_pending(&mut self, asked: &Path, path: &Path) {
        fn moved<T>(map: &mut HashMap<PathBuf, T>, asked: &Path, path: &Path) {
            if let Some(held) = map.remove(asked) {
                map.entry(path.to_path_buf()).or_insert(held);
            }
        }
        let waiting = self.opening.remove(asked).unwrap_or_default();
        let there = self.opening.entry(path.to_path_buf()).or_default();
        for window in waiting {
            if !there.contains(&window) {
                there.push(window);
            }
        }
        moved(&mut self.restoring, asked, path);
        moved(&mut self.encodings_wanted, asked, path);
        moved(&mut self.configs_wanted, asked, path);
        moved(&mut self.choices_wanted, asked, path);
        moved(&mut self.senders, asked, path);
        let places: Vec<_> = self.reopening.extract_if(|(_, at), _| at == asked).collect();
        for ((window, _), view) in places {
            self.reopening.entry((window, path.to_path_buf())).or_insert(view);
        }
        if self.linking.remove(asked) {
            self.linking.insert(path.to_path_buf());
        }
        let jumps = self.pending_goto.iter_mut().map(|goto| &mut goto.0);
        let after = self.goto_after.as_mut().and_then(|(at, _)| at.as_mut());
        let slots = self.windows.iter_mut().flat_map(|win| &mut win.pending_order).filter_map(|slot| match &mut slot.what {
            Restored::Path(at) => Some(at),
            _ => None,
        });
        for at in jumps.chain(after).chain(slots).chain(self.held.iter_mut().flat_map(|held| &mut held.files)) {
            if *at == asked {
                *at = path.to_path_buf();
            }
        }
    }

    /// Where a view is: the window holding it, and its place in that window's
    /// strip. Both are needed and both move, so an answer that arrives from a
    /// dialog thread looks them up again rather than trusting the index it was
    /// asked with. Bounded by the tabs on screen, like everything else here.
    pub(super) fn locate_view(&self, view: TabId) -> Option<(WindowId, usize)> {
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
    pub(super) fn would_lose_work(&self, view: TabId) -> bool {
        !self.work_lost(&[view]).is_empty()
    }

    /// The documents whose unsaved work goes when all of `leaving` do.
    pub(super) fn work_lost(&self, leaving: &[TabId]) -> Vec<DocId> {
        self.left_alone(leaving)
            .into_iter()
            .filter(|doc| {
                self.docs.get(*doc).is_some_and(|doc| {
                    // A commit message is abandoned by closing its tab, as the
                    // instructions in it say. And nothing in it is nothing to lose.
                    doc.linked.is_none()
                        && doc.commit.is_none()
                        && doc.is_dirty()
                        && !doc.read_only
                        && doc.text.len_chars() > 0
                })
            })
            .collect()
    }

    /// The documents nothing shows once `leaving` are gone. A tab of results
    /// that goes takes the views holding its files with it.
    pub(super) fn left_alone(&self, leaving: &[TabId]) -> HashSet<DocId> {
        let mut gone: HashSet<TabId> = leaving.iter().copied().collect();
        let alone = |gone: &HashSet<TabId>| -> HashSet<DocId> {
            let kept: HashSet<DocId> =
                self.views.iter().filter(|(id, _)| !gone.contains(id)).map(|(_, view)| view.doc).collect();
            gone.iter().filter_map(|id| self.views.get(id)).map(|view| view.doc).filter(|doc| !kept.contains(doc)).collect()
        };
        let first = alone(&gone);
        let held = first.iter().filter_map(|doc| self.docs.get(*doc)?.linked.as_deref()).flat_map(|linked| linked.views.values());
        let before = gone.len();
        gone.extend(held.copied());
        match gone.len() == before {
            true => first,
            false => alone(&gone),
        }
    }

    /// Close what was showing a file that has just been deleted.
    ///
    /// A tab left on a file that is gone shows something that is no longer
    /// there and can still be saved — and saving it writes the file back into
    /// existence, which is the fifth rule's failure arriving by another road.
    /// So those views go, without a question: the delete was already confirmed
    /// twice, and asking again about the tab is asking about the same thing.
    ///
    /// The exception is a buffer with unsaved work in it, which stays exactly
    /// where it is. The file is gone, so that buffer is the last copy of what
    /// the user wrote, and closing it would let a delete take something nobody
    /// asked it to take. The tab is left to be saved somewhere else.
    ///
    /// The window stays even when its last tab goes this way — unlike closing
    /// a tab by hand, which is the user saying they are done with the window
    /// too. Deleting a file in the sidebar is not that, and it must never be
    /// the thing that closes the editor.
    ///
    /// Bounded by what is open: every document is in `docs` already, so a
    /// folder that was deleted is never walked to find out what was under it.
    /// Every view of each of them, in whichever window — a file open twice is
    /// one file (the fourth rule) and both tabs are onto a name that has gone.
    pub(super) fn close_deleted(&mut self, paths: &[PathBuf], w: &Workers) {
        let gone: Vec<TabId> = self
            .views
            .iter()
            .filter(|(_, view)| {
                let Some(doc) = self.docs.get(view.doc) else {
                    return false;
                };
                let Some(path) = doc.path.as_deref() else {
                    return false;
                };
                !doc.edited()
                    && paths.iter().any(|gone| path == gone || path.starts_with(gone))
            })
            .map(|(id, _)| *id)
            .collect();
        for view in gone {
            let Some((window, index)) = self.locate_view(view) else {
                // A view no tab shows holds a file for a tab of results: its
                // lines there stay as they were, and the file is let go.
                if let Some(doc) = self.views.get(&view).map(|v| v.doc) {
                    self.unlink_doc(doc, w);
                }
                continue;
            };
            self.window = window;
            self.close_tab(index, w);
        }
    }

    /// Close a tab, asking first when that would throw work away.
    ///
    /// The question is a modal over this window — raised synchronously, and
    /// answered as an action like every other reply. Nothing is closed while
    /// it is up: the tab the user is being asked about stays exactly as it
    /// was, and a cancelled question leaves no trace.
    pub(super) fn close_tab_asking(&mut self, index: usize, w: &Workers) {
        let Some(view) = self.win().tabs.get(index).map(|t| t.id) else {
            return;
        };
        // The last tab of the last window is the editor: closing it is
        // quitting, and quitting is *all* it does — the tab is not closed on
        // the way out. What was on the screen when the editor went is what
        // comes back when it starts, and a tab taken out of `session.json`
        // first is the one thing that cannot come back. This is the same
        // gesture as the window's own close button, which has always left its
        // tabs alone, and now they agree.
        //
        // Nothing is asked, because nothing is lost: `session()` carries an
        // unsaved buffer whole. Where it will not — a buffer past
        // `MAX_UNSAVED`, which comes back as its file — the question is worth
        // asking and is asked below, exactly as it was.
        if self.closing_it_is_quitting(index)
            && (!self.would_lose_work(view) || self.session_will_keep(view))
        {
            let id = self.win().id;
            self.close_window(id, w);
            return;
        }
        if !self.would_lose_work(view) {
            self.close_last_tab(index, w);
            return;
        }
        let name = match self.links_unsaved(view).len() {
            0 => self.doc_of(view).map(|d| d.title()).unwrap_or_else(|| "this file".into()),
            1 => "the file changed through these results".into(),
            n => format!("the {n} files changed through these results"),
        };
        self.ask(dialog::Dialog {
            title: "Unsaved changes".into(),
            paths: Vec::new(),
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
    pub(crate) fn ask(&mut self, dialog: dialog::Dialog) {
        // Being the one funnel, this is also where the tenth rule's mechanical
        // half is checked, once, for every question the editor can ask: an
        // index past the end is a dialog where Enter presses nothing and the
        // ring is drawn around nothing, so the user has to guess what the
        // keyboard will do — which is the failure the rule is about. Which
        // *answer* is the safe one is a judgement and stays with each call
        // site; this is only that the two indices name a button that is there.
        debug_assert!(
            dialog.default < dialog.buttons.len() && dialog.cancel < dialog.buttons.len(),
            "dialog `{}`: default {} / cancel {} against {} button(s)",
            dialog.title,
            dialog.default,
            dialog.cancel,
            dialog.buttons.len()
        );
        // One at a time, and none dropped: a second waits its turn, unless it
        // is the one already being asked.
        let win = self.win_mut();
        let asked = |other: &dialog::Dialog| {
            other.title == dialog.title && other.message == dialog.message && other.paths == dialog.paths
        };
        match win.dialog.is_some() {
            true if win.dialog.iter().chain(win.questions.iter()).any(asked) => {}
            true => win.questions.push_back(dialog),
            false => win.dialog = Some(dialog),
        }
    }

    /// Put up whatever is waiting for the dialog to be free.
    pub(super) fn next_question(&mut self) {
        let win = self.win_mut();
        if win.dialog.is_none() {
            win.dialog = win.questions.pop_front();
        }
        self.ask_server_questions();
    }

    /// Leave, asking first when that would lose something. Nearly nothing is
    /// lost: the session carries unsaved text whole, up to a size.
    pub(super) fn quit(&mut self, restart: bool) {
        let mut lost: Vec<String> = self
            .docs
            .values()
            .filter(|doc| doc.is_dirty() && !doc.read_only && doc.commit.is_none() && doc.linked.is_none())
            .filter(|doc| doc.text.len_bytes() > session::MAX_UNSAVED)
            .map(|doc| doc.title())
            .collect();
        if lost.is_empty() {
            // What was typed goes only once it is known to be on the disk.
            match self.session().holds_text() {
                true => self.journal.leaving = Some(Leaving { restart, is_written: false }),
                false => self.leave(restart),
            }
            return;
        }
        lost.sort();
        self.ask(
            dialog::Dialog::confirm(
                "Unsaved changes",
                "These are too large to be kept until next time. Quit, and lose what is not saved in them?",
                dialog::Button::new("Quit", Action::QuitNow { restart }),
            )
            .about(lost),
        );
        // Asked from the Dock or the task bar, the window may be minimized.
        self.should_raise = Some(self.window);
    }

    pub(super) fn leave(&mut self, restart: bool) {
        self.should_restart = restart;
        self.should_quit = true;
    }

    /// The unsaved work has been written down, or could not be.
    pub(super) fn journaled(&mut self, written: Result<(), String>) {
        self.journal.writing = false;
        let Some(Leaving { restart, .. }) = self.journal.leaving.take_if(|leaving| leaving.is_written) else { return };
        let Err(why) = written else { return self.leave(restart) };
        let lost: Vec<String> = self
            .docs
            .values()
            .filter(|doc| doc.is_dirty() && !doc.read_only && doc.commit.is_none() && doc.linked.is_none())
            .map(|doc| doc.title())
            .collect();
        self.ask(
            dialog::Dialog::confirm(
                "Unsaved changes",
                format!("What is not saved could not be kept until next time: {why}\n\nQuit, and lose it?"),
                dialog::Button::new("Quit", Action::QuitNow { restart }),
            )
            .about(lost),
        );
        self.should_raise = Some(self.window);
    }

    /// Whether a write of this file is on its way to the disk.
    pub(super) fn is_saving(&self, path: &Path) -> bool {
        self.saving.values().any(|saving| saving.path == path)
    }

    /// The session, when unsaved work has changed since it was last written
    /// down and the typing has paused — and, if not yet, how long until then.
    ///
    /// The exit writes the session too; this is for the exits nobody chose.
    /// Per frame it is a version compared per open document. What goes out
    /// shares the ropes, so the text is only copied by the thread writing it.
    pub fn journal_due(&mut self) -> Result<Box<Session>, Option<std::time::Duration>> {
        /// How long without a keystroke, and how long at most with them.
        const PAUSE: std::time::Duration = std::time::Duration::from_secs(2);
        const AT_MOST: std::time::Duration = std::time::Duration::from_secs(20);
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (id, doc) in &self.docs {
            if doc.is_dirty() && !doc.read_only {
                (id, doc.version, &doc.path).hash(&mut hasher);
            }
        }
        // And which tabs there are: a computer that stops brings back the ones
        // that were open, not the ones it started with.
        for win in &self.windows {
            win.tabs.iter().for_each(|tab| (tab.id, tab.group).hash(&mut hasher));
        }
        let now = hasher.finish();
        if self.journal.seen != Some(now) {
            // The first look is what the start read, which is on disk already.
            if self.journal.seen.replace(now).is_some() {
                let at = std::time::Instant::now();
                self.journal.moved = Some(self.journal.moved.map_or((at, at), |(first, _)| (first, at)));
            }
        }
        let left = match (&self.journal.leaving, self.journal.moved) {
            (Some(leaving), _) if !leaving.is_written => std::time::Duration::ZERO,
            (_, Some((first, last))) => PAUSE.saturating_sub(last.elapsed()).min(AT_MOST.saturating_sub(first.elapsed())),
            (_, None) => return Err(None),
        };
        // One write at a time; the reply to it wakes the frame that asks again.
        if !left.is_zero() || self.journal.writing {
            return Err((!left.is_zero()).then_some(left));
        }
        self.journal.moved = None;
        let session = self.session();
        // Everything the start read is back, and that is all that changed.
        if let Some(read) = self.journal.read.take()
            && self.journal.leaving.is_none()
            && read == session.tabs_read()
        {
            return Err(None);
        }
        self.journal.writing = true;
        if let Some(leaving) = &mut self.journal.leaving {
            leaving.is_written = true;
        }
        Ok(Box::new(session))
    }

    /// Open the unsaved tabs of a session that is not otherwise wanted: this
    /// launch named its own files, and the next exit writes over the only copy.
    pub fn restore_unsaved(&mut self, session: Session, w: &Workers) {
        let windows = session.windows.into_iter().flat_map(|window| window.tabs);
        for tab in session.tabs.into_iter().chain(windows).filter(|tab| tab.text.is_some()) {
            self.restore_tab(tab, w);
        }
    }

    /// Whether closing this tab would leave the editor with nothing open
    /// anywhere — which makes closing it the same gesture as closing the last
    /// window, and therefore quitting.
    ///
    /// The settings window is not somewhere left to look: it is a page about
    /// the editor, with no tabs and no sidebar. The same judgement
    /// `close_window` makes about the same question, and it has to stay the
    /// same one, or the tab would be closed here and the window would decline
    /// to quit after it.
    pub(super) fn closing_it_is_quitting(&self, index: usize) -> bool {
        if self.win().tabs.len() != 1 || index != 0 {
            return false;
        }
        let here = self.win().id;
        !self
            .windows
            .iter()
            .any(|win| win.id != here && win.settings.is_none())
    }

    /// Whether quitting would bring this tab back with its work in it.
    ///
    /// `session()` writes an unsaved buffer's text out whole, so quitting
    /// keeps it — that is what makes closing the last tab a question worth not
    /// asking. Two things it will not carry: a buffer past
    /// `session::MAX_UNSAVED`, which comes back as its file, and a document
    /// with nothing to come back to at all.
    pub(super) fn session_will_keep(&self, view: TabId) -> bool {
        let Some(doc) = self.doc_of(view) else {
            return false;
        };
        // The files a tab of results changed go into the session as tabs of
        // their own (`window_session`).
        if doc.linked.is_some() {
            return self
                .links_unsaved(view)
                .iter()
                .all(|(doc, _)| self.docs.get(*doc).is_some_and(|d| d.path.is_some() && d.text.len_bytes() <= session::MAX_UNSAVED));
        }
        if doc.read_only || doc.commit.is_some() {
            return false;
        }
        doc.text.len_bytes() <= session::MAX_UNSAVED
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
    pub(super) fn close_last_tab(&mut self, index: usize, w: &Workers) {
        self.close_tab(index, w);
        if self.win().tabs.is_empty() {
            let id = self.win().id;
            self.close_window(id, w);
        }
    }

    pub(super) fn close_tab(&mut self, index: usize, w: &Workers) {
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
        let to_last_used = self.settings().close_to_last_used;
        // Opened again while the rest of its session comes back, it is somebody's.
        let rank = self.restored_ranks(self.win()).get(index).copied();
        if let Some(slot) = rank.and_then(|rank| self.win_mut().pending_order.get_mut(rank)) {
            slot.what = Restored::Missing;
        }
        let tab = self.win_mut().take_tab(index, to_last_used);
        // The shelf belongs to the view, so it goes when the view does. A job
        // still running behind it keeps running and finds nothing to report
        // into, which is the same thing closing any output tab means.
        self.shelves.remove(&tab.id);
        self.close_completions_of(tab.id, w);
        let closing = self.views.remove(&tab.id);
        let doc = closing.as_ref().map(|v| v.doc);
        let view = closing.and_then(|v| Some(v.session(&self.docs.get(v.doc)?.text))).unwrap_or_default();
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
        let composed = doc.and_then(|d| self.docs.get(d)).is_some_and(|d| d.is_composed());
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
            self.win_mut().remember_closed(session::ClosedSession { path: None, git: Some(git), view, at: index });
        } else if let Some(path) = doc
            .and_then(|d| self.docs.get(d))
            .and_then(|d| d.path.clone())
            .filter(|_| !composed)
        {
            self.places.record(path.clone(), view.clone());
            self.win_mut().remember_closed(session::ClosedSession { path: Some(path), git: None, view, at: index });
        }

        if let Some(doc) = doc {
            self.let_go(doc, w);
        }

        // The last tab in a folder closing is one watch nobody wants any more.
        self.doc_watches_due = true;
    }

    pub(super) fn save_active(&mut self, w: &Workers, force_dialog: bool, format: bool) {
        let Some(index) = self.win().active_tab else { return };
        self.save_tab(index, w, force_dialog, format);
    }

    /// Write a tab. `format` is the caller's permission for the formatter to
    /// run first, not the setting: `format.on_save` says what a save does, and
    /// `false` here is the user asking for this one save to skip it — the file
    /// exactly as it is on the screen. Everything that saves on the user's
    /// behalf rather than at their word — Save All, the dialog on a close —
    /// passes `true` and so obeys the setting.
    pub(super) fn save_tab(&mut self, index: usize, w: &Workers, force_dialog: bool, format: bool) {
        let Some(tab) = self.win().tabs.get(index).map(|t| t.id) else {
            return;
        };
        self.save_view(tab, w, force_dialog, format);
    }

    /// Write a view's document: a tab's, or one a tab of results holds open.
    pub(super) fn save_view(&mut self, tab: TabId, w: &Workers, force_dialog: bool, format: bool) {
        let Some(view) = self.views.get(&tab) else { return };
        let doc_id = view.doc;
        let Some(doc) = self.docs.get(doc_id) else { return };

        if doc.picture.is_some() {
            return self.set_status("a picture is only looked at here: there is nothing to save");
        }
        // A commit message is saved by committing it: there is no file under
        // it, and asking where to put it would be the wrong question.
        if doc.commit.is_some() {
            self.git_commit_buffer(doc_id, w);
            return;
        }
        // A tab of find results is saved by saving the files changed through
        // it. Save As still writes the tab itself.
        if doc.linked.is_some() && !force_dialog {
            if self.save_disputed(tab, w) {
                return;
            }
            if self.save_links(doc_id, w).is_empty() {
                self.set_status("nothing to save");
            }
            return;
        }

        let path = doc.path.clone();
        if force_dialog || path.is_none() {
            self.save_as_dialog(w, doc_id, None);
            return;
        }

        if self.save_disputed(tab, w) {
            return;
        }

        // What changes the file goes first, and the write is what is left: so
        // what is on disk is what was fixed and laid out rather than the text a
        // moment before it. A round trip stands between any two of them, and
        // `save` on the question is what carries the save across it — every
        // way one of those can end goes on to the next.
        if !format {
            return self.write_now(tab, w);
        }
        // Two Ctrl+S in the time one round trip takes is one save: written now,
        // the file would be the text the first one was waiting to have laid out.
        if !self.save_waiting(doc_id) {
            self.save_on(tab, None, w);
        }
    }

    /// Whether a save of this document is waiting on a server or a formatter:
    /// of the document, since two views of a file are one buffer.
    pub(super) fn save_waiting(&self, doc: DocId) -> bool {
        self.asks.values().any(|ask| ask.save && ask.doc == doc) || self.formats.values().any(|job| job.save && job.doc == doc) || self.trimming.contains_key(&doc)
    }

    /// Whether this *document* already has a formatter running over it.
    ///
    /// The document and not the view: two views of one file are one buffer
    /// (the fourth rule), so two of them saving is one rope laid out once. A
    /// second job would be a second subprocess over text the first is about to
    /// change, and the later of the two answers would be applied to a document
    /// the other had already moved.
    pub(super) fn laying_out(&self, doc: DocId) -> bool {
        self.formats.values().any(|job| job.doc == doc)
    }

    /// Lay a view's document out, by whatever answers for it.
    ///
    /// The one place the order is decided, so a save and the Format command
    /// cannot disagree about the same file: a formatter named in
    /// `format.json` that matches this file first — it is what the project's
    /// own build runs, and it reads the project's own config — and the
    /// language server only where nothing there does.
    ///
    /// `true` when something was dispatched and there is now an answer to wait
    /// for. `false` is "nothing lays this file out", and the caller does
    /// whatever it was going to do anyway — which for a save is write it.
    ///
    /// Whether an entry's `when` holds is *not* decided here: it is a question
    /// for the filesystem, and this runs on the UI thread. What is decided
    /// here is whether any entry could answer at all, which is a look at an
    /// extension and a name.
    pub(super) fn lay_out_with(&mut self, tab: TabId, save: bool, w: &Workers) -> bool {
        let Some(view) = self.views.get(&tab) else { return false };
        let doc_id = view.doc;
        let Some(doc) = self.docs.get(doc_id) else { return false };
        // Composed text — a hover, a list of places — has no file to lay out.
        if doc.read_only {
            return false;
        }
        let dispatch = doc.path.clone().and_then(|path| {
            // What the colourer says it is actually using, which is `None`
            // until the first window of colours has arrived. That only costs
            // the entries matched by syntax rather than by extension — the
            // ones for files with no extension to go on — and a file being
            // saved is a file that has been on the screen.
            let syntax = doc.syntax.clone();
            let formatters: Vec<crate::user::format::Formatter> = self
                .format_settings
                .candidates(&path, syntax.as_deref())
                .into_iter()
                .cloned()
                .collect();
            (!formatters.is_empty()).then(|| crate::workers::format::Job {
                path,
                text: doc.text.clone(),
                ending: doc.line_ending.as_str(),
                tabs: self.indent_tabs(doc),
                tab_width: self.tab_width(doc),
                timeout_ms: self.format_settings.timeout_ms,
                formatters,
            })
        });
        let version = doc.version;
        if let Some(job) = dispatch {
            let request = self.next_request();
            self.formats
                .insert(request, PendingFormat { view: tab, doc: doc_id, version, save });
            crate::workers::format::lay_out(&w.actions, request, job);
            return true;
        }
        self.lay_out_by_server(tab, save, w)
    }

    /// The other half: ask the language server, which is what is left when the
    /// project names no formatter for this file.
    ///
    /// A save's question carries no range — the whole file, never the
    /// selection, because laying out only the lines that happen to be selected
    /// would be a surprising thing for Ctrl+S to do. Asked by name it carries
    /// whatever is selected, which is the one thing a server can do that a
    /// command line formatter cannot.
    pub(super) fn lay_out_by_server(&mut self, tab: TabId, save: bool, w: &Workers) -> bool {
        if !self.format_settings.language_server {
            return false;
        }
        let detail = match self.ask_detail(tab, Ask::Format, None) {
            Detail::Layout { width, spaces, final_newline, run } => Detail::Layout {
                width,
                spaces,
                final_newline,
                run: match save {
                    true => None,
                    false => run,
                },
            },
            other => other,
        };
        // `lsp_query` writes the file itself down every road out of it — no
        // server, no file, no answer — so handing the save over is safe.
        self.lsp_query(
            tab,
            Question { auto: save, detail, save, ..Question::about(Ask::Format) },
            w,
        );
        true
    }

    /// Somebody asked for this file to be laid out, by name.
    pub(super) fn lay_out(&mut self, tab: TabId, w: &Workers) {
        if self.laying_out(self.views.get(&tab).map(|v| v.doc).unwrap_or_default()) {
            return;
        }
        if !self.lay_out_with(tab, false, w) {
            self.set_status("nothing here lays this file out");
        }
    }

    /// What a formatter of the project's said about a document.
    ///
    /// Every arm ends in the file being written when a save was waiting on it.
    /// That is the whole of the rule: a formatter that is missing, refuses,
    /// hangs, or answers about text the user has since typed over must not
    /// cost somebody their Ctrl+S.
    pub(super) fn laid_out(&mut self, request: u64, laid: crate::workers::format::Laid, w: &Workers) {
        use crate::workers::format::Laid;
        let Some(job) = self.formats.remove(&request) else { return };
        let save = job.save;
        // Closed meanwhile, with another view of it still up: the document was
        // what was asked about.
        let still = self.views.contains_key(&job.view).then_some(job.view);
        let Some(view) = still.or_else(|| self.a_view_of(job.doc)) else { return };
        let write = |state: &mut AppState, w: &Workers| {
            if save {
                state.write_now(view, w);
            }
        };
        // Lazy, never stale: edits computed against text that has since been
        // typed over would land on the wrong characters. The save still
        // happens — the point of a save is the text, and the laying out was
        // the part that could be missed.
        let Some(doc) = self.docs.get(job.doc).filter(|doc| doc.version == job.version) else {
            write(self, w);
            return;
        };
        let laid = match laid {
            Laid::Edits(splices) if self.stays_unterminated(doc) => laid_unterminated(splices, doc.len_chars()),
            laid => laid,
        };
        match laid {
            Laid::Edits(splices) => {
                self.apply_splices(job.doc, &splices, w);
                write(self, w);
            }
            Laid::Unchanged => match save {
                true => write(self, w),
                false => self.set_status("already laid out that way"),
            },
            // Nothing the project names answers for this file after all —
            // every entry that matched is either not configured here or not
            // installed. The server is what is left, and it is asked exactly
            // as it would have been if no entry had matched.
            Laid::Declined(missing) => {
                if let Some(name) = missing
                    && self.format_complaints.insert(name.clone())
                {
                    self.set_status(format!("{name} is not installed"));
                }
                if !self.lay_out_by_server(view, save, w) {
                    write(self, w);
                }
            }
            Laid::Failed(why) => {
                self.set_status(why);
                write(self, w);
            }
        }
    }

    /// Make the changes a formatter asked for.
    ///
    /// The same path a server's edits take (`apply_lsp_edits`), for the same
    /// reasons: one transaction, so undo takes the whole laying out back in
    /// one press; `follow_edits`, so every caret in every view of this
    /// document rides the change rather than being put back at an offset that
    /// has moved; and the highlighter and the server told afterwards, once.
    pub(super) fn apply_splices(
        &mut self,
        doc_id: DocId,
        splices: &[crate::workers::format::Splice],
        w: &Workers,
    ) {
        let Some(document) = self.docs.get(doc_id) else { return };
        // A tab of results is written only through its links.
        if document.read_only || document.linked.is_some() {
            return;
        }
        let last = document.len_chars();
        let runs = splices
            .iter()
            .filter(|splice| splice.start <= splice.end && splice.end <= last)
            .map(|splice| (splice.start, splice.end, splice.text.clone()))
            .collect();
        self.replace_runs(doc_id, runs, w);
    }

    /// Whether this file has no final newline and is not to be given one.
    pub(super) fn stays_unterminated(&self, doc: &Document) -> bool {
        !self.auto_edits(doc).final_newline && final_newline_edit(doc, &[]).is_some()
    }

    /// What saving does to the text first: trailing blanks off, and a final
    /// terminator on, each as the settings say. One undo step for both. A line
    /// the colours have not reached keeps its blanks unless it was `asked`
    /// about, which says those that end in a string.
    pub(super) fn tidy_for_save(&mut self, tab: TabId, doc_id: DocId, asked: Option<&[usize]>, w: &Workers) {
        let Some(doc) = self.docs.get(doc_id) else { return };
        if doc.read_only {
            return;
        }
        let auto = self.auto_edits(doc);
        // Bottom-up like the trims below it, so the one at the very end goes
        // first and the trim of the last line still finds its blanks.
        let is_kept = |line: usize| asked.is_none_or(|strings| strings.contains(&line));
        let trims = if auto.trim { trailing_blanks(doc, &is_kept) } else { Vec::new() };
        let mut edits: Vec<Edit> = final_newline_edit(doc, &trims).filter(|_| auto.final_newline).into_iter().collect();
        edits.extend(trims);
        self.splice(tab, doc_id, edits, history::Grouping::Tidying, w);
    }

    /// Edits the editor makes by itself, bottom to top: an undo step of their
    /// own, with every caret carried along.
    pub(super) fn splice(&mut self, tab: TabId, doc_id: DocId, edits: Vec<Edit>, grouping: history::Grouping, w: &Workers) {
        self.splice_with(tab, doc_id, edits, grouping, |_| (), w);
    }

    /// The same, with a last word on where the view's carets are left.
    pub(super) fn splice_with(&mut self, tab: TabId, doc_id: DocId, edits: Vec<Edit>, grouping: history::Grouping, place: impl FnOnce(&mut Vec<Caret>), w: &Workers) {
        if edits.is_empty() {
            return;
        }
        let before: Vec<Caret> = self.views.get(&tab).map(|v| v.carets().to_vec()).unwrap_or_default();

        let Some(doc) = self.docs.get_mut(doc_id) else { return };
        doc.apply_edits(&edits);
        let moved = document::Moved::by(&edits);
        let mut after: Vec<Caret> = before
            .iter()
            .map(|caret| Caret {
                anchor: moved.map(caret.anchor),
                cursor: moved.map(caret.cursor),
                ..*caret
            })
            .collect();
        place(&mut after);
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after);
        }
        let after = self.views.get(&tab).map(|view| view.carets().to_vec()).unwrap_or_default();
        self.follow_edits(Some(tab), doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            grouping,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// What to call a document that has no name yet: what it is called on its
    /// tab, ending as files in its language do.
    pub(super) fn name_to_save(&self, doc: &Document) -> String {
        let name = doc.file_name();
        let is_named = doc.path.is_some() || Path::new(&name).extension().is_some();
        let syntax = doc.syntax.as_deref().filter(|syntax| !is_named && *syntax != "Plain Text");
        let ending = syntax.and_then(|syntax| self.syntax_names.iter().find(|known| &*known.name == syntax)?.extension.clone());
        ending.map_or(name.clone(), |ending| format!("{name}.{ending}"))
    }

    /// Ask where a document goes, and then save it there the ordinary way.
    ///
    /// The dialog answers with a *path* and nothing else. It used to write the
    /// file itself, on the dialog's own thread, which made Save As the one
    /// save that never went through anything a save goes through — no
    /// formatter, no trailing whitespace trimmed, and its own copy of the
    /// bookkeeping `FileSaved` already does. Now the buffer is retargeted to
    /// the new name and `save_tab` writes it, so "Save As" is Ctrl+S with a
    /// different name on the front and nothing else about it is different.
    ///
    /// `close` is a view that goes once the write has landed — an untitled tab
    /// being saved on its way out. It waits for the write like every other
    /// close does (`close_after_save`), so a write that fails leaves the tab,
    /// and the work in it, exactly where it was. A cancelled dialog produces
    /// nothing at all, which cancels the close with it.
    pub(super) fn save_as_dialog(&self, w: &Workers, doc: DocId, close: Option<TabId>) {
        let Some(document) = self.docs.get(doc) else { return };
        let tx = w.actions.clone();
        let start = self.cwd();
        let suggested = self.name_to_save(document);
        ask_the_desktop(&w.actions, move || {
            let mut dialog = rfd::FileDialog::new().set_file_name(suggested);
            // Made here rather than where it was chosen: the scratch folder is
            // a filesystem call and `cwd` answers on the UI thread. A folder
            // the dialog cannot open is a dialog that starts wherever the
            // desktop likes, which is the one thing this is here to avoid.
            if let Some(dir) = start.map(|dir| match crate::user::scratch_dir() {
                Some(scratch) if scratch == dir => {
                    crate::user::scratch_dir_made().unwrap_or(dir)
                }
                _ => dir,
            }) {
                dialog = dialog.set_directory(dir);
            }
            // Several asked for together are asked about one after another.
            static ASKING: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let answer = {
                let _turn = ASKING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                dialog.save_file()
            };
            let Some(path) = answer else { return };
            // The buffer *becomes* the file at the new path — it is not opened
            // a second time there. Sending `OpenPath` used to read what had
            // just been written into a second document with a second undo
            // history, leaving the original tab still pointing at the old name
            // and two ropes for one file: exactly the state the editor exists
            // to make impossible.
            let path = canonical_target(path);
            let config = crate::user::editor_config::EditorConfig::of(&path);
            let _ = tx.send(Action::ConfigRead { path: path.clone(), config });
            let _ = tx.send(Action::SavedAs { doc, path, close });
        });
    }
}

impl AppState {
    pub(super) fn undo_history_loaded(&mut self, mut store: crate::user::undo::Store, w: &Workers) {
                self.undo_read = true;
                for (from, to) in std::mem::take(&mut self.undo_moves) {
                    store.retarget(&from, &to);
                }
                // Under what this session already knows: a tab closed an hour
                // ago left a history for a path the file may also have an
                // entry for, and the newer one is the one in hand.
                self.undo_store.absorb(store);
                // And the keystroke that asked for it, now that there is
                // something for it to walk back through.
                for (tab, undo) in std::mem::take(&mut self.undo_pending) {
                    self.undo_redo(tab, undo, w);
                }
    }

    pub(super) fn save_and_close_view(&mut self, view: crate::state::tab::TabId, w: &Workers) {
                let Some((window, index)) = self.locate_view(view) else {
                    return;
                };
                self.window = window;
                // Before the close is left waiting on a write that is not made.
                if self.save_disputed(view, w) {
                    return;
                }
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

    pub(super) fn save_all_tabs(&mut self, w: &Workers) {
                // Only tabs that have a file and something to write: an
                // untitled buffer would pop a dialog per tab. A tab of results
                // writes the files it changed.
                for index in 0..self.win().tabs.len() {
                    let Some(tab) = self.win().tabs.get(index).map(|t| t.id) else { continue };
                    if let Some(results) = self.results_doc(tab) {
                        if !self.save_disputed(tab, w) {
                            self.save_links(results, w);
                        }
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

    pub(super) fn reload_path(&mut self, path: PathBuf, w: &Workers) {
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

    pub(super) fn show_text(&mut self, label: String, text: String, syntax: Option<std::sync::Arc<str>>, w: &Workers) {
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

    pub(super) fn open_new(&mut self, path: PathBuf, w: &Workers) {
                if let Some(doc) = self.doc_by_path(&path) {
                    self.show_open_doc(doc);
                    return;
                }
                // Its unsaved text is on its way: an empty buffer would take its place.
                if self.restoring.contains_key(&path) {
                    self.open_path(path, w);
                    return;
                }
                let mut document = Document::ending_in(Some(path.clone()), Rope::new(), self.settings().new_line_ending);
                // Nothing on disk yet: the buffer is the only copy.
                document.gone = true;
                w.fs.read_configs(vec![path.clone()]);
                w.ipc.claim(path);
                let doc = self.docs.insert(document);
                self.open_doc_tab(doc);
                self.request_highlight(doc, w);
                self.doc_watches_due = true;
    }

    pub(super) fn on_open_paths(&mut self, paths: Vec<PathBuf>, w: &Workers) {
                for path in paths {
                    // Folders have no tab to open; opening one means showing
                    // what is in it. The listing that put the row there says
                    // which it is; `open_path` finds out about any other.
                    if self.tree_cache.is_listed_dir(&path) == Some(true) {
                        self.apply(Action::ToggleDir { root: None, path }, w);
                    } else {
                        self.open_path(path, w);
                    }
                }
    }

    pub(super) fn open_in_browser(&mut self, paths: Vec<PathBuf>, w: &Workers) {
                let browser = self.settings().browser.trim().to_string();
                for path in paths {
                    let url = paths::file_url(&path);
                    match browser.is_empty() {
                        true => crate::workers::os::open_url(&w.actions, url),
                        false => crate::workers::os::hand_to(&w.actions, browser.clone(), url),
                    }
                }
    }

    pub(super) fn run_tool(&mut self, name: String, paths: Vec<PathBuf>, w: &Workers) {
                let Some(tool) = self.settings().tools_here().find(|t| t.name == name).cloned() else {
                    self.set_status(format!("no tool named {name} in settings.json"));
                    return;
                };
                for path in paths {
                    crate::workers::os::run_tool(&w.actions, w.fs.quiet(), tool.clone(), path);
                }
    }

    pub(super) fn open_file_dialog(&mut self, w: &Workers) {
                // Dialogs block; never on the UI thread.
                let tx = w.actions.clone();
                let start = self.cwd();
                ask_the_desktop(&w.actions, move || {
                    if let Some(path) = super::sidebar::dialog_in(start).pick_file() {
                        let _ = tx.send(Action::OpenPath(path));
                    }
                });
    }

    pub(super) fn path_claimed(&mut self, path: PathBuf, elsewhere: bool, w: &Workers) {
                if !elsewhere {
                    // A session's unsaved buffer is newer than its file, so
                    // the text it came back with is what the document says —
                    // the disk is not read at all, and it opens unsaved.
                    match self.restoring.remove(&path) {
                        Some(Unsaved { text, disk }) => {
                            self.apply(
                                Action::FileLoaded {
                                    path: path.clone(),
                                    text: Rope::from(text.as_str()),
                                    disk,
                                },
                                w,
                            );
                            if let Some(doc) = self
                                .doc_by_path(&path)
                                .and_then(|id| self.docs.get_mut(id))
                            {
                                doc.history.never_saved();
                            }
                            // The file may have changed since that text was kept.
                            if disk.is_some() {
                                let encoding = self.encoding_of(&path);
                                w.fs.check_file(path, self.reads_binaries(), encoding, disk);
                            }
                        }
                        None => {
                            let wanted = self.encodings_wanted.get(&path).copied();
                            w.fs.read_file(path, self.reads_binaries(), wanted, self.settings().editorconfig)
                        }
                    }
                    return;
                }
                // Text the session held unsaved is nowhere else: it comes back
                // as a buffer of its own, in the window that asked for it.
                let text = self.restoring.remove(&path);
                let window = self.opening.get(&path).and_then(|asked| asked.first()).copied();
                // Nothing to open here, and nothing may go on waiting for it.
                self.abandon_open(&path);
                let mut said = format!("{} is open in another window", path.display());
                if let Some(Unsaved { text, .. }) = text {
                    let here = self.window;
                    self.window = window.filter(|id| self.win_by(*id).is_some()).unwrap_or(here);
                    self.apply(Action::RestoreBuffer { path: None, text, disk: None }, w);
                    self.window = here;
                    said.push_str(": what was unsaved here is in a tab of its own");
                }
                self.set_status(said);
                self.replace_when_ready(w);
    }

    /// A tab wanted back whose file cannot be read, its disk unplugged as like
    /// as not, is a closed one. One of the session's is the next to reopen;
    /// one that was just reopened goes behind the others, not in their way.
    pub(super) fn keep_unread(&mut self, path: &Path) {
        for win in &mut self.windows {
            let Some(Reopening { view, at, .. }) = self.reopening.remove(&(win.id, path.to_path_buf())) else { continue };
            let closed = session::ClosedSession { path: Some(path.to_path_buf()), git: None, view, at: at.unwrap_or(win.tabs.len()) };
            match win.pending_order.iter().any(|slot| matches!(&slot.what, Restored::Path(at) if at == path)) {
                true => win.remember_closed(closed),
                false if win.closed.len() < session::MAX_CLOSED => win.closed.insert(0, closed),
                false => {}
            }
        }
    }

    pub(super) fn is_picture(&self, path: &Path) -> bool {
        self.doc_by_path(path).and_then(|id| self.docs.get(id)).is_some_and(|doc| doc.picture.is_some())
    }

    pub(super) fn picture_read(&mut self, path: PathBuf, picture: crate::workers::pictures::Picture, w: &Workers) {
        let is_wanted = self.opening.contains_key(&path);
        // A tab of results wants lines to edit.
        if self.linking.contains(&path) {
            return self.file_is_binary(path, w);
        }
        match self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id)) {
            Some(doc) if doc.picture.is_some() => {
                doc.picture = Some(Box::new(picture));
                doc.gone = false;
            }
            Some(_) => {}
            // Closed while it was being read.
            None if !is_wanted => return,
            None => {
                self.docs.insert(Document::of_picture(path.clone(), picture));
            }
        }
        if is_wanted {
            // What its text is marked with is never compared: it has none.
            self.file_loaded(path, ropey::Rope::new(), Some(0), w);
        }
    }

    pub(super) fn file_is_binary(&mut self, path: PathBuf, w: &Workers) {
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

    pub(super) fn file_loaded(&mut self, path: PathBuf, text: ropey::Rope, disk: Option<u64>, w: &Workers) {
                if self.has_left(&path) {
                    return;
                }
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
                let wanted = self.encodings_wanted.remove(&path);
                let doc = match self.doc_by_path(&path) {
                    Some(doc) => doc,
                    None => {
                        let mut document = Document::ending_in(Some(path.clone()), text, self.settings().new_line_ending);
                        document.disk = disk;
                        if let Some(wanted) = wanted {
                            document.encoding = Some(wanted.encoding);
                            document.chosen.encoding = wanted.is_chosen;
                        }
                        if let Some((syntax, indent)) = self.choices_wanted.remove(&path) {
                            document.choose(syntax.as_deref(), indent);
                        }
                        self.docs.insert(document)
                    }
                };
                match self.configs_wanted.remove(&path) {
                    Some(config) => self.set_config(doc, config),
                    // Put back from a session, with no read to go with it.
                    None => w.fs.read_configs(vec![path.clone()]),
                }
                // What this buffer and the file now agree on, worked out by
                // whoever had the bytes. A re-read carries it back out, and one
                // that answers with the same mark is a notification about
                // nothing.
                if let Some(document) = self.docs.get_mut(doc) {
                    // Not over the mark of a buffer that was there already: this
                    // text did not go into it, and may be another.
                    document.disk = document.disk.or(disk);
                    document.gone = false;
                }
                // Unless this text never came off the disk at all — a buffer
                // put back from the session with work in it that was never
                // saved. The file is not read into it, but what the file *holds*
                // still has to be knowable, or the first thing to write it gets
                // a modal question about a change nobody made.
                if disk.is_none() {
                    w.fs.mark_file(path.clone(), wanted.map(|wanted| wanted.encoding));
                }
                for window in asked {
                    self.window = window;
                    let front = self.win().active_tab_id();
                    match self.tab_of_doc(doc) {
                        Some(index) => self.win_mut().active_tab = Some(index),
                        None => self.open_doc_tab(doc),
                    }
                    self.restored_behind(front);
                    // A restored session says which tab was showing; it lands
                    // once that window has the tabs to count.
                }
                // A window closed meanwhile has nowhere to put its place.
                self.reopening.retain(|(_, at), _| *at != path);
                self.settle_pending_active();
                // Lines of it shown in a tab of results are its lines now.
                self.link_doc(doc);
                // The tab that asked for it went while it was being read:
                // nothing holds it, so it is not kept.
                if for_links && self.let_go(doc, w) {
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
                self.doc_watches_due = true;
                self.ask_git(&path, w);
                self.resolve_pending_goto();
    }

    pub(super) fn file_reloaded(&mut self, path: PathBuf, text: ropey::Rope, disk: Option<u64>, compared: Option<document::Compared>, w: &Workers) {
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
                let moved = compared.and_then(|compared| compared.of(&doc.text)).unwrap_or_else(|| document::Reload::new(&doc.text, &new));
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
                        (disk, crate::user::user_file(self.own_name(&path)).is_some())
                    {
                        self.user_marks.insert(self.own_name(&path).to_path_buf(), mark);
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
                crate::workers::release::text(std::mem::replace(&mut doc.text, new));
                doc.disk = disk;
                doc.gone = false;
                // The file on disk may have been rewritten with different
                // terminators; the status line has to say what is there now.
                doc.line_ending = document::LineEnding::detect(&doc.text).unwrap_or(doc.line_ending);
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
                self.origins_follow(None, id, |pos| moved.map(pos).min(len));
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
                        (view.scroll_y, view.scroll_row) = (view.folds.to_visible(top) as f64, row);
                    }
                    self.clamp_scroll(tab);
                }
                self.request_highlight(id, w);
                self.notify_lsp_change(id, w);
                // The tab is showing one of the editor's own files, and it
                // really changed: what is read *from* it changes with it. The
                // buffer and the setting are the same file and follow it
                // together, which is the sixth rule read the other way round.
                self.own_file_read(&path, disk, w);
                // In the window that is showing it, which is not necessarily
                // the one being typed in.
                let was = self.window;
                if let Some(window) = self.window_showing(id) {
                    self.window = window;
                }
                // Said in the log, that would be one more change to it.
                if crate::logfile::path().as_ref() != Some(&path) {
                    self.set_status(format!("reloaded {}", path.display()));
                }
                self.window = was;
    }

    /// Have a file that may have changed read, if whoever shows it follows the
    /// disk: a buffer, or one of the editor's own files.
    fn look_again(&self, path: &Path, doc: Option<&Document>, w: &Workers) {
                    // A write of ours still in flight settles this itself: its
                    // reply says what the file holds, and reading it half
                    // written would answer about neither version.
                    //
                    // Whether the file is still there is not asked here — that
                    // is a `stat` per path on the UI thread, and the worker is
                    // about to open it anyway. A file that has gone answers
                    // with silence, because `known` says this read came from a
                    // notification rather than from somebody asking.
                    if self.is_saving(path) || doc.is_some_and(|doc| doc.is_held) {
                        return;
                    }
                    if doc.is_some_and(|doc| doc.picture.is_some()) {
                        w.fs.read_picture(path.to_path_buf());
                        return;
                    }
                    // What we last agreed this file held — the buffer's, or,
                    // for a file of ours with no tab on it, what we last wrote
                    // or read. The worker answers only if the file has moved
                    // on from it.
                    let known = match doc {
                        Some(d) => d.known(),
                        None => self.user_marks.get(self.own_name(path)).copied(),
                    };
                    // Edited, not dirty: a buffer whose file went away with
                    // nothing typed into it follows the file when it comes back.
                    let dirty = doc.is_some_and(|d| d.edited());
                    let encoding = doc.and_then(|d| d.encoding);
                    match doc.is_some() && !dirty {
                        // A buffer with nothing to lose follows what is on
                        // disk, so the text itself is what is wanted.
                        true => w.fs.reload_file(path.to_path_buf(), self.reads_binaries(), encoding, doc.map(|d| d.text.clone()), known),
                        // A buffer that has been edited here, or a file of ours
                        // with no tab on it: what is wanted is only whether it
                        // changed. One is a question for the user, the other is
                        // a re-read of a setting.
                        false => w.fs.check_file(path.to_path_buf(), self.reads_binaries(), encoding, known),
                    }
    }

    /// One of the editor's own files holds this now. What is read from it changes
    /// with it, unless it is what the editor wrote: reading that back would put
    /// it over whatever was changed since.
    fn own_file_read(&mut self, path: &Path, disk: Option<u64>, w: &Workers) {
        let own = self.own_name(path).to_path_buf();
        let Some(kind) = crate::user::user_file(&own) else { return };
        let was = disk.and_then(|mark| self.user_marks.insert(own, mark));
        if disk.is_none() || was != disk {
            self.reload_user_file(kind, w);
        }
    }

    /// The worker read the file and it is not what this buffer had —
    /// the only shape of watcher event that is worth a modal question,
    /// and the only one that gets here.
    /// The watcher lost events. What was missed cannot be known, so
    /// what is on screen is asked again — and only what is on screen:
    /// the folders the tree shows and the files that are open. Both are
    /// the bound everything else here works to, and both are quiet when
    /// nothing changed, so a lost event costs a listing per visible
    /// folder and a read per open file, once.
    pub(super) fn fs_lost_track(&mut self, w: &Workers) {
                // The watches themselves may be what was lost — a directory
                // replaced under its own name has a live watch on a dead inode
                // — so they go back on first, before anything is read through
                // them.
                w.fs.rewatch();
                // Every window's folders, because the watches were every
                // window's. The listings are shared, so this is one call per
                // folder however many windows are showing it.
                self.list_shown(|_| true, w);
                self.list_shut(|_| true, w);
                self.ask_configs(Path::new(""), w);
                self.git_head_changed(w);
                for doc in self.docs.values() {
                    if let Some(path) = &doc.path {
                        self.look_again(path, Some(doc), w);
                    }
                }
                for doc in self.docs.keys().collect::<Vec<_>>() {
                    self.project_again(doc, w);
                }
                // And everything in the user folder, which is in force whether or
                // not a tab is showing it. Each answered only if it changed.
                if let Some(root) = self.user_folders.root.clone() {
                    self.user_folders.moved.extend(crate::user::WATCHED.iter().chain([&crate::user::FONTS_DIR]).map(|folder| root.join(folder)));
                }
                self.sync_user_watches(w);
    }

    /// The file really did change — the worker read it and compared it
    /// with what we last agreed it held. Two things can care: a buffer
    /// that has been edited here, which is a question for the user, and
    /// one of the editor's own files, which is a setting to read again.
    /// Both, when a config file is also open in a tab.
    pub(super) fn file_differs(&mut self, path: PathBuf, disk: Option<u64>, w: &Workers) {
                // Same as a reload: a save that went out after the read did
                // makes this answer about a version of the file that is on its
                // way to being replaced by ours.
                if self.is_saving(&path) {
                    return;
                }
                self.own_file_read(&path, disk, w);
                let Some(id) = self.doc_by_path(&path) else { return };
                // Told to stop following it: nobody is asked.
                if self.docs.get(id).is_some_and(|doc| doc.is_held) {
                    return;
                }
                // It was read, so it is there. And as it was last seen, when it was
                // only gone for a while: of a disk put back each thing told is a look.
                let mut is_as_it_was = false;
                if let Some(doc) = self.docs.get_mut(id) {
                    doc.gone = false;
                    is_as_it_was = disk.is_some() && doc.disk == disk;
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
                if is_as_it_was {
                    return;
                }
                // A set, so the burst of events one save by another program
                // arrives as is one question.
                self.conflicts.insert(path);
    }

    /// The files the view with the keyboard shows that changed on disk under
    /// unsaved work: its own, or those a tab of results holds.
    fn disputed(&self, view: TabId) -> Option<DocId> {
        if self.conflicts.is_empty() {
            return None;
        }
        let shown = self.views.get(&view)?.doc;
        let linked = self.docs.get(shown)?.linked.as_deref();
        std::iter::once(shown).chain(linked.into_iter().flat_map(|linked| linked.views.keys().copied())).find(|doc| {
            // One that has gone since has nothing to be reloaded from.
            self.docs.get(*doc).is_some_and(|doc| !doc.gone && doc.path.as_ref().is_some_and(|path| self.conflicts.contains(path)))
        })
    }

    /// Whether saving this view would write over a change nobody has been
    /// asked about; if so its tab comes to the front, which asks.
    pub(super) fn save_disputed(&mut self, view: TabId, w: &Workers) -> bool {
        if self.disputed(view).is_none() {
            return false;
        }
        if let Some((window, index)) = self.locate_view(view) {
            self.window = window;
            self.select_tab(index, w);
        }
        true
    }

    /// Ask about a file that changed on disk under unsaved work, once it is
    /// the one in front: about any other, the question interrupts work it has
    /// nothing to do with, and is answered without seeing what would be lost.
    /// Whether it did, asked once a frame of the window with the focus.
    pub fn ask_about_disk(&mut self, w: &Workers) -> bool {
        if self.win().dialog.is_some() {
            return false;
        }
        let Some(id) = self.win().focus().and_then(|view| self.disputed(view)) else { return false };
        let Some(doc) = self.docs.get(id) else { return false };
        let Some(path) = doc.path.clone() else { return false };
        // Undone since, or saved: nothing to lose, so it follows the disk.
        if !doc.edited() {
            let (known, encoding, was) = (doc.disk, doc.encoding, Some(doc.text.clone()));
            self.conflicts.remove(&path);
            w.fs.reload_file(path, self.reads_binaries(), encoding, was, known);
            return false;
        }
        // Up already, in another window showing it too.
        if self.windows.iter().filter_map(|win| win.dialog.as_ref()).any(|dialog| dialog.about_a_change_on_disk(&path)) {
            return false;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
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
                dialog::Button::new("Keep Mine", Action::KeepBuffer(path)),
            ],
            // Keeping the unsaved work is the answer that cannot lose
            // anything, so it is what Enter and Escape both do.
            default: 2,
            cancel: 2,
        });
        true
    }

    pub(super) fn file_saved(&mut self, save: u64, path: PathBuf, disk: Option<u64>, made: Option<Vec<PathBuf>>, w: &Workers) {
                let mut saved = self.saving.remove(&save);
                // Another program renamed it as it was being written: what was
                // made is a file of the old name, and its own has the old text, or
                // on Windows is gone: `ReplaceFileW` takes it wherever it went.
                if let Some(saved) = saved.take_if(|saved| saved.path != path && (made.is_some() || !saved.is_left) && self.doc_by_path(&saved.path).is_some())
                    && let Some(doc) = self.doc_by_path(&saved.path)
                {
                    let mut folders = made.unwrap_or_default();
                    // Made for another file of theirs that is as much a stray:
                    // whichever goes last leaves them empty.
                    for folder in self.saving.values().flat_map(|saving| &saving.strays).flat_map(|stray| &stray.folders) {
                        if path.starts_with(folder) && !folders.contains(folder) {
                            folders.push(folder.clone());
                        }
                    }
                    self.write_doc(doc, None, w);
                    if let Some(again) = self.saving.get_mut(&self.next_save) {
                        again.strays = saved.strays;
                        if !saved.is_left {
                            again.strays.push(crate::workers::fs::Stray { path, text: saved.text, encoding: saved.encoding, folders });
                        }
                    }
                    return;
                }
                // Under the name it has now, which a rename may have changed
                // while the write was out.
                let path = saved.as_ref().map_or(path, |saved| saved.path.clone());
                for stray in saved.iter_mut().flat_map(|saved| std::mem::take(&mut saved.strays)) {
                    let is_wanted = stray.path == path || self.opening.contains_key(&stray.path) || self.doc_by_path(&stray.path).is_some();
                    if !is_wanted {
                        w.fs.take_back(stray);
                    }
                }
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
                            for by in &doc.servers {
                                w.lsp.did_save(path.clone(), by.clone(), doc.text.clone());
                            }
                        }
                self.config_touched(&path, w);
                // Written out: whatever the disagreement was, it is settled,
                // and the next change to this file is a new question.
                self.conflicts.remove(&path);
                self.set_status(format!("saved {}", path.display()));
                // A Save As moved the document; its new folder is what to
                // watch, and its old one may no longer be wanted.
                self.doc_watches_due = true;
                // A commit, a checkout or a rebase may have happened while the
                // file sat here; a save is the moment the editor next has
                // reason to look.
                self.ask_git(&path, w);
                // Editing your shortcuts should take effect when you save them
                // — that file, and only that file.
                if let Some(kind) = crate::user::user_file(self.own_name(&path)) {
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

    pub(super) fn encoding_found(&mut self, path: PathBuf, encoding: Option<crate::state::encoding::Enc>) {
                match self.doc_by_path(&path).and_then(|id| self.docs.get_mut(id)) {
                    Some(doc) => doc.encoding = encoding,
                    // Its text is right behind, and takes it from here.
                    None => match encoding {
                        Some(encoding) => _ = self.encodings_wanted.insert(path, encoding::Wanted { encoding, is_chosen: false }),
                        None => _ = self.encodings_wanted.remove(&path),
                    },
                }
                self.set_status(match encoding {
                    Some(encoding) => format!("read as {}", encoding.name()),
                    None => "the file is UTF-8 now".to_string(),
                });
    }

    /// Followed again, the file is read as if it had just changed.
    pub(super) fn toggle_follow_file(&mut self, id: DocId, w: &Workers) {
        let Some(doc) = self.docs.get_mut(id) else { return };
        doc.is_held ^= true;
        let (is_held, path) = (doc.is_held, doc.path.clone());
        self.set_status(match is_held {
            true => "left as it is when its file changes",
            false => "follows its file",
        });
        if let Some(path) = path.filter(|_| !is_held) {
            self.fs_changed(vec![(path, crate::workers::lsp::Touch::Changed)], w);
        }
    }

    /// A shut root has no rows to correct, and may itself be gone or back.
    fn list_shut(&mut self, which: impl Fn(&Path) -> bool, w: &Workers) {
        for root in self.shown_dirs() {
            if which(&root) && !self.windows.iter().any(|win| win.tree.shows_open(&root)) {
                self.list_dir(root, w);
            }
        }
    }

    pub(super) fn fs_changed(&mut self, touched: Vec<(PathBuf, crate::workers::lsp::Touch)>, w: &Workers) {
                // The servers hear about it too. A branch switched in a
                // terminal or a dependency installed changes files nobody has
                // open, and a server told nothing goes on answering about the
                // tree as it was. Bounded by what the watcher reported, which
                // is bounded by the folders on screen — this starts no watch
                // and walks nothing.
                w.lsp.watched(
                    touched
                        .iter()
                        .filter(|(path, _)| crate::user::user_file(self.own_name(path)).is_none())
                        .cloned()
                        .collect(),
                );
                self.heard_on_disk(&touched);
                // The editor's own memory comes and goes each time it is written.
                let memory = self.user_folders.root.as_ref().map(|root| root.join(crate::user::SESSION_DIR));
                let is_memory = |path: &Path| memory.as_ref().is_some_and(|memory| path.starts_with(memory));
                if touched.iter().any(|(path, touch)| *touch != crate::workers::lsp::Touch::Changed && !is_memory(path)) {
                    self.files_moved += 1;
                }
                self.user_folders_touched(&touched, w);
                self.projects_touched(&touched, w);
                // A repository made or taken away is another branch, or none.
                for (path, touch) in &touched {
                    if *touch != crate::workers::lsp::Touch::Changed && path.file_name().is_some_and(|name| name == ".git") {
                        self.git_reask_branch(path.parent().unwrap_or(path), w);
                    }
                }
                let paths: Vec<PathBuf> = touched.into_iter().map(|(path, _)| path).collect();
                let named: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
                // A folder that went, came or was replaced is told of alone, and
                // what is open in it went, came or was replaced with it.
                let within: Vec<PathBuf> = self
                    .docs
                    .values()
                    .filter_map(|doc| doc.path.clone())
                    .filter(|path| !named.contains(path.as_path()) && path.ancestors().any(|above| named.contains(above)))
                    .collect();
                // Nobody says anything more of a file only looked at once.
                for path in &paths {
                    let checked: Vec<Key> = self.elsewhere.get(path).into_iter().flat_map(|said| said.keys()).filter(|by| self.checked.contains_key(by)).cloned().collect();
                    for by in &checked {
                        self.take_back(path, by);
                    }
                }
                for path in &paths {
                    self.config_touched(path, w);
                }
                // What names a repository's branch changed — somebody switched,
                // here or in a terminal. Ask what it says now, for the files
                // open under it. Only that file: a `.git` directory is written to
                // constantly, and re-reading on every object written would be
                // a question per file of a fetch.
                for path in &paths {
                    if path.file_name().is_some_and(|name| name == "HEAD" || name == crate::workers::fs::TABLES) {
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
                let open = self.docs_by_path();
                for path in paths.iter().chain(&within) {
                    let doc = open.get(path.as_path()).copied();
                    if doc.is_none() && crate::user::user_file(self.own_name(path)).is_none() {
                        continue;
                    }
                    self.look_again(path, doc, w);
                }
                // Relist only what is actually on screen. A change in a folder
                // watched for an open file's sake, or remembered as expanded
                // inside a collapsed one, has no rows to correct.
                //
                // Every window, not the focused one: the watches are the union
                // of what all of them show, so a folder open in the window
                // behind this one is a folder whose rows have to keep up. The
                // listing is shared, so one relist answers for all of them.
                //
                // And what is open under a path that was touched: a folder
                // taken away and made again says nothing of the ones in it.
                let holding: HashSet<&Path> = paths.iter().filter_map(|path| path.parent()).collect();
                self.list_shown(|dir| holding.contains(dir) || dir.ancestors().any(|above| named.contains(above)), w);
                self.list_shut(|dir| dir.ancestors().any(|above| named.contains(above)), w);
    }
}
