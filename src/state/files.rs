//! A file's life here: opened, asked about, saved, laid out, closed.

use super::*;

impl AppState {
    /// A path by the name an open file of it has. One that is open under this
    /// very name has it already, and the disk is not asked.
    pub(super) fn real_path(&self, path: PathBuf) -> PathBuf {
        match self.doc_by_path(&path) {
            Some(_) => path,
            None => path.canonicalize().unwrap_or(path),
        }
    }

    pub(super) fn open_path(&mut self, path: PathBuf, w: &Workers) {
        let path = self.real_path(path);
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
        let open = self.doc_by_path(&path);
        if open.is_none() && path.is_dir() {
            // Cheap metadata call on a path the user just clicked; not a walk.
            //
            // Added beside what is on show, never instead of it. A folder
            // arrives here by being dropped on the window, opened from a file
            // manager, or handed over by another process, and every one of
            // those is "and this one too" — taking the sidebar away for it
            // loses folders the user assembled and never asked to close.
            self.apply(Action::AddTreeRoot(path), w);
            return;
        }
        // A file opened is a file to work in, by whatever route — a double
        // click, a new file, a drop. Left in the tree, the next Ctrl+V pastes
        // files into the project and Delete deletes one.
        self.win_mut().pane = Pane::Editor;
        if let Some(doc) = open {
            if let Some(index) = self.tab_of_doc(doc) {
                self.win_mut().active_tab = Some(index);
                return;
            }
            // The document is here — another window holds it, say — so the tab is a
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
        let Some(this) = self.views.get(&view) else {
            return false;
        };
        let Some(doc) = self.docs.get(this.doc) else {
            return false;
        };
        // A tab of results loses what it holds open: the files changed
        // through it that nothing else shows.
        if doc.linked.is_some() {
            return !self.links_unsaved(view).is_empty();
        }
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
    pub(super) fn ask(&mut self, dialog: dialog::Dialog) {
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
            self.should_restart = restart;
            self.should_quit = true;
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
        // Tabs of the last session still being read are not in this one yet,
        // and writing it now would be writing them out of it.
        if !self.opening.is_empty() || !self.restoring.is_empty() {
            return Err(None);
        }
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (id, doc) in &self.docs {
            if doc.is_dirty() && !doc.read_only {
                (id, doc.version, &doc.path).hash(&mut hasher);
            }
        }
        let now = hasher.finish();
        if self.journal.seen != Some(now) {
            // The first look is what the start read, which is on disk already.
            if self.journal.seen.replace(now).is_some() {
                let at = std::time::Instant::now();
                self.journal.moved = Some(self.journal.moved.map_or((at, at), |(first, _)| (first, at)));
            }
        }
        let Some((first, last)) = self.journal.moved else { return Err(None) };
        let left = PAUSE
            .saturating_sub(last.elapsed())
            .min(AT_MOST.saturating_sub(first.elapsed()));
        // One write at a time; the reply to it wakes the frame that asks again.
        if !left.is_zero() || self.journal.writing {
            return Err((!left.is_zero()).then_some(left));
        }
        self.journal.moved = None;
        self.journal.writing = true;
        Ok(Box::new(self.session()))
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
        let tab = self.win_mut().tabs.remove(index);
        // The shelf belongs to the view, so it goes when the view does. A job
        // still running behind it keeps running and finds nothing to report
        // into, which is the same thing closing any output tab means.
        self.shelves.remove(&tab.id);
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
                if let Some(mut document) = self.docs.remove(doc) {
                    // What was done in it is not over because the tab is: the
                    // file opened again gets its history back.
                    self.keep_history(&document);
                    if let Some(linked) = document.linked.take() {
                        self.drop_links(*linked, false, w);
                    }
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

        // A commit message is saved by committing it: there is no file under
        // it, and asking where to put it would be the wrong question.
        if doc.commit.is_some() {
            self.git_commit_buffer(doc_id, w);
            return;
        }
        // A tab of find results is saved by saving the files changed through
        // it. Save As still writes the tab itself.
        if doc.linked.is_some() && !force_dialog {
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

        // The formatter first, when the user asked for that: the file is laid
        // out and *then* written, so what is on disk is what was formatted
        // rather than the text a moment before it. A round trip stands between
        // the two, and `save` on the question is what carries the save across
        // it — every way that question can end writes the file.
        //
        // The whole file, never the selection: laying out only the lines that
        // happen to be selected is a thing to ask for by name, and it would be
        // a surprising thing for Ctrl+S to do.
        let syntax = self.syntax_of(doc_id);
        let not_here = syntax.is_some_and(|s| self.format_settings.not_on_save.iter().any(|n| n == s));
        if format
            && self.format_settings.on_save
            && !not_here
            && !self.formatting_to_save(tab)
            && !self.laying_out(doc_id)
        {
            // The project's own tool first, and the server only where nothing
            // here matches the file — `lay_out_with` is the one place that
            // order is decided, so a save and the Format command cannot come
            // to different answers about the same file.
            if self.lay_out_with(tab, true, w) {
                return;
            }
        }
        self.write_now(tab, w);
    }

    /// Whether this view already has a save waiting on the formatter.
    ///
    /// Two Ctrl+S in the time one round trip takes is one save, not two: the
    /// second would ask again, and `lsp_query` would let the first question go
    /// — which writes the file at once, from the text as it stands, which is
    /// the thing the first Ctrl+S was waiting to have formatted.
    pub(super) fn formatting_to_save(&self, view: TabId) -> bool {
        self.asks
            .values()
            .any(|ask| ask.save && ask.view == view)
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
            let request = self.next_ask;
            self.next_ask += 1;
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
            Detail::Layout { width, spaces, run } => Detail::Layout {
                width,
                spaces,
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
        let write = |state: &mut AppState, w: &Workers| {
            if save {
                state.write_now(job.view, w);
            }
        };
        if !self.views.contains_key(&job.view) {
            return;
        }
        // Lazy, never stale: edits computed against text that has since been
        // typed over would land on the wrong characters. The save still
        // happens — the point of a save is the text, and the laying out was
        // the part that could be missed.
        if self.docs.get(job.doc).map(|d| d.version) != Some(job.version) {
            write(self, w);
            return;
        }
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
                if !self.lay_out_by_server(job.view, save, w) {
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
        let mut edits: Vec<Edit> = splices
            .iter()
            .filter(|splice| splice.start <= splice.end && splice.end <= last)
            .map(|splice| Edit {
                start: splice.start,
                removed: document.text.slice(splice.start..splice.end).to_string(),
                inserted: splice.text.clone(),
            })
            .filter(|edit| edit.removed != edit.inserted)
            .collect();
        // Back to front, so every `start` is still true when its splice runs.
        edits.sort_by_key(|edit| edit.start);
        edits.reverse();
        if edits.is_empty() {
            return;
        }
        let Some(document) = self.docs.get_mut(doc_id) else { return };
        for edit in &edits {
            document.apply_edit(edit);
        }
        self.follow_edits(None, doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Nobodys, edits),
            history::Grouping::Alone,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// What saving does to the text first: trailing blanks off, and a final
    /// terminator on, each as the settings say. One undo step for both.
    pub(super) fn tidy_for_save(&mut self, tab: TabId, doc_id: DocId, w: &Workers) {
        let before: Vec<Caret> = self
            .views
            .get(&tab)
            .map(|v| v.carets().to_vec())
            .unwrap_or_default();

        let Some(doc) = self.docs.get(doc_id) else { return };
        if doc.read_only {
            return;
        }
        let final_newline = self.settings().auto_edits(doc.syntax.as_deref()).final_newline;
        // Bottom-up like the trims below it, so the one at the very end goes
        // first and the trim of the last line still finds its blanks.
        let mut edits: Vec<Edit> = final_newline_edit(doc).filter(|_| final_newline).into_iter().collect();
        if self.settings().trim_trailing_whitespace_on_save {
            edits.extend(trailing_blanks(doc));
        }
        if edits.is_empty() {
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
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.clone());
        }
        self.follow_edits(Some(tab), doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            history::Grouping::Alone,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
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
        let suggested = document.title();
        ask_the_desktop(move || {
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
            let Some(path) = dialog.save_file() else { return };
            // The buffer *becomes* the file at the new path — it is not opened
            // a second time there. Sending `OpenPath` used to read what had
            // just been written into a second document with a second undo
            // history, leaving the original tab still pointing at the old name
            // and two ropes for one file: exactly the state the editor exists
            // to make impossible.
            let _ = tx.send(Action::SavedAs { doc, path: canonical_target(path), close });
        });
    }
}
