//! What was open, written down on the way out and put back on the way in.

use super::*;

/// A tab as the session has it, while the list of them is put together.
struct Written {
    /// Where it is in its window, if it is there yet.
    index: Option<usize>,
    /// Where the session being brought back had it.
    rank: usize,
    tab: session::TabSession,
}

impl AppState {
    /// How much text one buffer may have for the session to carry it.
    fn most_unsaved(&self) -> usize {
        if self.is_ended { usize::MAX } else { session::MAX_UNSAVED }
    }

    /// What to write to `session.json`: the shell's shape, and every tab in
    /// it. A tab that is exactly its file is written as a path, because the
    /// file is where its text lives; a tab whose buffer says something the
    /// file does not — unsaved work, or a buffer that never had a file —
    /// carries its text, because nowhere else has it.
    pub fn session(&self) -> Session {
        // Never the settings window: it holds nothing that was open, and a
        // window with no tabs restored next start is an empty shell to close
        // by hand. It is opened by asking for it, which takes one chord.
        let mut windows = self
            .windows
            .iter()
            .filter(|win| win.settings.is_none())
            .map(|win| self.window_session(win));
        let first = windows.next().unwrap_or_default();

        Session {
            active: first.active,
            tabs: first.tabs,
            // Every other window, so a two-screen arrangement comes back the
            // way it was left rather than collapsing into one.
            windows: windows
                .enumerate()
                .filter(|(at, win)| *at + 1 < session::MAX_WINDOWS || win.has_unsaved())
                .map(|(_, win)| win)
                .collect(),
            // The first window's sidebar is the top-level fields; every other
            // window's is in its own entry.
            tree_roots: first.tree_roots,
            open: first.open,
            closed: first.closed,
            last_command: first.last_command,
            last_dir: first.last_dir,
            picked: first.picked,
            groups: first.groups,
            sidebar: first.sidebar,
            places: first.places,
            // The first window's, at the top level like the rest of its shape.
            // `main` reads this one before there is a window to ask.
            geometry: first.geometry,
            // Not any window's: one list of questions for the editor, which is
            // what somebody pressing Up in a box is asking for.
            searches: self.searches.clone(),
            // Filled in on the way out by the frame loop, which is where the
            // window layer can be asked what the compositor called this set of
            // windows. Nothing in `AppState` knows it, and nothing here can:
            // it is not a fact about what was open.
            wayland_session: None,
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
    /// Tabs, not `views`: a popup is a view too, and a look taken through one
    /// is not where you were in the file.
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
                if doc.is_composed() {
                    continue;
                }
                if let Some(path) = doc.path.clone() {
                    places.record(path, view.session(&doc.text));
                }
            }
        }
        places
    }

    pub(super) fn window_session(&self, win: &Window) -> session::WindowSession {
        let fronts: Vec<TabId> = win.fronts().collect();
        // Of the views of a buffer without a file, the one that brings it back:
        // that of its question, where it was the answer to one.
        let mut keepers: HashMap<DocId, TabId> = HashMap::new();
        for tab in &win.tabs {
            let Some(doc) = self.views.get(&tab.id).map(|view| view.doc) else { continue };
            if self.docs.get(doc).is_some_and(|doc| doc.path.is_none()) {
                let keeper = keepers.entry(doc).or_insert(tab.id);
                if self.shelves.contains_key(&tab.id) && !self.shelves.contains_key(keeper) {
                    *keeper = tab.id;
                }
            }
        }
        let keeper_of = |index: usize| {
            let tab = win.tabs[index].id;
            keepers.get(&self.views.get(&tab)?.doc).copied().filter(|keeper| *keeper != tab)
        };
        // While a session is coming back, what it said of a tab stands: its
        // place, and whether it is in front.
        let ranks = self.restored_ranks(win);
        let slot_of = |rank: usize| win.pending_order.get(rank);
        let mut written: Vec<Written> = win
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, t)| {
                let doc = self.doc_of(t.id)?;
                let view = self.views.get(&t.id).map(|v| v.session(&doc.text)).unwrap_or_default();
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
                // A find-files answer comes back as the *question*, for the
                // reason git output does: the list is something the walk can
                // produce again, and the one written down on the way out would
                // be a list of files that may not be there by the time it is
                // read back. Without this the tab was saved as an untitled
                // buffer full of paths — which is what it looked like on the
                // way back in.
                if let Some(files) = self.shelves.get(&t.id).and_then(|shelf| shelf.files()) {
                    return Some((
                        index,
                        session::TabSession {
                            find: Some(session::FindSession {
                                query: self
                                    .shelves
                                    .get(&t.id)
                                    .map(|shelf| shelf.query().to_string())
                                    .unwrap_or_default(),
                                mode: files.mode.name().to_string(),
                                case: files.case,
                                roots: files.roots.clone(),
                            }),
                            view,
                            ..session::TabSession::default()
                        },
                    ));
                }
                // A find-in-files answer, the same way. What was typed through
                // it is in its files, which come back as tabs of their own
                // (below) when nothing else holds them.
                if let Some(find) = self.shelves.get(&t.id).and_then(|shelf| shelf.find()) {
                    let shelf = &self.shelves[&t.id];
                    return Some((
                        index,
                        session::TabSession {
                            search: Some(session::SearchSession {
                                query: shelf.query().to_string(),
                                replacement: shelf.replacement().to_string(),
                                how: find.how,
                                without: find.without,
                                reach: find.reach,
                                include: find.include.clone(),
                                context: find.context,
                                context_lines: find.context_lines,
                                roots: find.roots.clone(),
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
                if doc.is_composed() || doc.commit.is_some() {
                    return None;
                }
                // The text, only when the file does not already say it. An
                // enormous unsaved buffer is left as its path rather than
                // copied into the session file on every exit; that is the one
                // case where reopening shows the file instead of the work.
                let text = (doc.is_dirty() || doc.path.is_none())
                    .then(|| doc.text.clone())
                    .filter(|text| text.len_bytes() <= self.most_unsaved());
                (doc.path.is_some() || text.is_some()).then_some((
                    index,
                    session::TabSession {
                        path: doc.path.clone(),
                        is_held: doc.is_held,
                        encoding: doc.encoding.map(|e| e.name().to_string()),
                        is_encoding_chosen: doc.chosen.encoding,
                        syntax: doc.syntax_choice.as_ref().filter(|_| doc.chosen.syntax).map(|s| s.to_string()),
                        indent: doc.chosen.indent,
                        sender: doc.path.as_deref().and_then(|path| self.sender_of(path)),
                        disk: doc.disk.filter(|_| text.is_some()),
                        text,
                        // Where it was looking and how it was reading —
                        // a tab that comes back at the top of the file is a
                        // tab you have to find your place in again.
                        view,
                        ..Default::default()
                    },
                ))
            })
            .map(|(index, tab)| {
                let Tab { id, is_pinned, group, .. } = win.tabs[index];
                let is_front = slot_of(ranks[index]).map_or_else(|| win.active_tab != Some(index) && fronts.contains(&id), |slot| slot.is_front);
                Written { index: Some(index), rank: ranks[index], tab: session::TabSession { is_pinned, group, is_front, ..tab } }
            })
            .collect();
        let place_of = |written: &[Written], tab: TabId| written.iter().position(|one| one.index.is_some_and(|index| win.tabs[index].id == tab));
        for at in 0..written.len() {
            if let Some(of) = written[at].index.and_then(keeper_of).and_then(|keeper| place_of(&written, keeper)) {
                let session::TabSession { view, is_pinned, group, is_front, .. } = std::mem::take(&mut written[at].tab);
                written[at].tab = session::TabSession { copy_of: Some(of), view, is_pinned, group, is_front, ..Default::default() };
            }
        }
        // What was typed through a tab of results is in files nothing else
        // shows, and comes back as tabs of those files.
        for tab in win.tabs.iter() {
            // Once per tab of results, from its first view in any window.
            let Some(results) = self.results_doc(tab.id) else { continue };
            let first = self
                .windows
                .iter()
                .flat_map(|other| other.tabs.iter())
                .find(|other| self.views.get(&other.id).is_some_and(|v| v.doc == results));
            if first.is_none_or(|first| first.id != tab.id) {
                continue;
            }
            for (doc, hidden) in self.session_unsaved(results) {
                let Some(document) = self.docs.get(doc) else { continue };
                let text = document.text.clone();
                if text.len_bytes() > self.most_unsaved() {
                    continue;
                }
                written.push(Written {
                    index: None,
                    rank: win.pending_order.len(),
                    tab: session::TabSession {
                        path: document.path.clone(),
                        encoding: document.encoding.map(|e| e.name().to_string()),
                        is_encoding_chosen: document.chosen.encoding,
                        syntax: None,
                        indent: Default::default(),
                        sender: document.path.as_deref().and_then(|path| self.sender_of(path)),
                        text: Some(text),
                        disk: document.disk,
                        view: self.views.get(&hidden).map(|v| v.session(&document.text)).unwrap_or_default(),
                        group: tab.group,
                        ..Default::default()
                    },
                });
            }
        }
        // Tabs whose files have not landed yet: a disk may never answer, and
        // the only other copy of these is the session this one is written over.
        for path in self.opening.iter().filter(|(_, waiting)| waiting.contains(&win.id)).map(|(path, _)| path) {
            let (syntax, indent) = self.choices_wanted.get(path).cloned().unwrap_or_default();
            let rank = win.pending_order.iter().position(|slot| matches!(&slot.what, Restored::Path(at) if at == path)).unwrap_or(win.pending_order.len());
            let slot = slot_of(rank);
            written.push(Written {
                index: None,
                rank,
                tab: session::TabSession {
                    path: Some(path.clone()),
                    encoding: self.encodings_wanted.get(path).map(|wanted| wanted.encoding.name().to_string()),
                    is_encoding_chosen: self.encodings_wanted.get(path).is_some_and(|wanted| wanted.is_chosen),
                    syntax,
                    indent,
                    sender: self.sender_of(path),
                    text: self.restoring.get(path).map(|unsaved| Rope::from_str(&unsaved.text)),
                    disk: self.restoring.get(path).and_then(|unsaved| unsaved.disk),
                    view: self.reopening.get(&(win.id, path.clone())).map(|reopening| reopening.view.clone()).unwrap_or_default(),
                    is_pinned: self.reopening.get(&(win.id, path.clone())).is_some_and(|reopening| reopening.is_pinned),
                    is_held: self.reopening.get(&(win.id, path.clone())).is_some_and(|reopening| reopening.is_held),
                    group: slot.map_or_else(|| win.group(), |slot| slot.group),
                    is_front: slot.is_some_and(|slot| slot.is_front),
                    ..session::TabSession::default()
                },
            });
        }
        // And the other views of what was open.
        for (rank, slot) in win.pending_order.iter().enumerate() {
            let Restored::Copy { of, view, is_pinned } = &slot.what else { continue };
            let (path, copy_of) = match win.pending_order.get(*of).map(|slot| &slot.what) {
                Some(Restored::Path(path)) => (Some(path.clone()), None),
                Some(Restored::Tab(tab)) => match self.doc_of(*tab).and_then(|doc| doc.path.clone()) {
                    Some(path) => (Some(path), None),
                    None => (None, place_of(&written, *tab)),
                },
                _ => continue,
            };
            let tab = session::TabSession { path, copy_of, view: view.clone(), is_pinned: *is_pinned, group: slot.group, is_front: slot.is_front, ..Default::default() };
            written.push(Written { index: None, rank, tab });
        }
        // In the order of the session it is coming back from, and each copy
        // told where what it is of went.
        let mut order: Vec<usize> = (0..written.len()).collect();
        order.sort_by_key(|at| written[*at].rank);
        for one in &mut written {
            one.tab.copy_of = one.tab.copy_of.and_then(|of| order.iter().position(|at| *at == of));
        }
        written.sort_by_key(|one| one.rank);
        // Tab indices shift when a tab is not written at all, so remember the
        // position within the list we are actually writing.
        let active = match win.pending_active.filter(|_| win.is_coming_back() && !win.pending_order.is_empty()) {
            Some(rank) => written.iter().position(|one| one.rank == rank),
            None => win.active_tab.and_then(|at| written.iter().position(|one| one.index == Some(at))),
        };
        let mut groups = win.groups.clone();
        win.pending_tab_scroll.iter().for_each(|(group, scroll)| groups.set_scroll(*group, *scroll));
        let tabs: Vec<session::TabSession> = written.into_iter().map(|one| one.tab).collect();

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
            active,
            tabs,
            tree_roots: win.tree.roots().to_vec(),
            sidebar: win.sidebar,
            open,
            // What this window shut lately, so "reopen closed tab" is still
            // there in the morning. Already bounded where it is kept.
            closed: win.closed.clone(),
            // What its palette last ran, so the command you were repeating all
            // afternoon is still under the cursor in the morning. By caption,
            // which is the row it selects.
            last_command: win.last_command.as_ref().and_then(|c| c.caption()),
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
            groups,
            // Where it was and how big — what the window is *built* with next
            // start, which is why it is read every frame rather than asked for
            // here: by the time the editor is exiting there is no window left
            // to ask.
            geometry: win.geometry,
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
    ///
    /// The path is the folder's own, with no link in it to be looked up.
    pub(super) fn show_tree_root(&mut self, path: PathBuf, expand: bool, first: bool, w: &Workers) {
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
        // A folder arriving is a project arriving: the files already open
        // under it belong to it now rather than to whatever contained them
        // before, which for a file under no folder at all was the window's own
        // folder at all. Each of those is closed on the server it was announced to
        // and announced again on the one that owns it.
        self.resync_lsp_roots(w);
        // A root's own row, which is the one place a root and a path are the
        // same thing. The row is not selected: a folder arriving in the sidebar
        // is not a gesture at a row, and taking the selection for it would
        // throw away what the user had picked to add a folder beside it. What
        // arrived is shown by `reveal` scrolling to it.
        let place = Place::root(path.clone());
        if expand {
            self.tree_mut().expand(&place);
            self.opened_dirs(&[path], w);
        } else {
            // Removed rather than merely left out: a root arrives expanded,
            // and a session that says it was shut has to be able to say so.
            self.tree_mut().collapse(&place);
            self.sync_tree_watches(w);
        }
    }

    /// Put one window's sidebar back: the folders it showed and which of them
    /// were open. Per window, because the tree is per window — coming back to
    /// two windows both showing the first one's folders is one of them lost.
    ///
    /// Costs one listing per remembered directory, which is what the user
    /// clicking them open would have cost, and is capped the same way. One
    /// that is not there has its row, as it does when it goes while on show.
    pub(super) fn restore_tree(&mut self, window: &session::WindowSession, w: &Workers) {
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
        for root in &roots {
            let expand = open.contains(root.as_path());
            self.show_tree_root(root.clone(), expand, false, w);
        }
        // The rows that were open, as rows: the root a folder was open under
        // is part of which row it was, so it is what was written and what is
        // read back.
        let open: Vec<Place> = window
            .open
            .iter()
            .map(|(root, path)| Place::new(root.clone(), path))
            .collect();
        let mut opened = Vec::new();
        for place in open.into_iter().take(session::MAX_EXPANDED) {
            let dir = place.path.clone();
            // Only the ones a root still shows. A session names its roots and
            // its open folders separately, so a root that is gone — dropped
            // past `MAX_TREE_ROOTS` — can
            // leave folders behind that nothing in the sidebar leads to, and
            // an open folder no row can reach is a listing and a watch for a
            // row that is never drawn.
            if !self.tree().is_root(&place.root)
                || !dir.starts_with(&place.root)
                || self.tree().is_expanded(&place.root, &dir)
            {
                continue;
            }
            self.tree_mut().expand(&place);
            opened.push(dir);
        }
        self.opened_dirs(&opened, w);
    }

    /// Everything a session restores goes through `apply`, so restoring cannot
    /// reach any state that opening the same things by hand would not.
    pub(super) fn restore_session(&mut self, session: Session, w: &Workers) {
        self.journal.read = Some(session.tabs_read());
        // The first window is the one we already have; the rest are opened as
        // they are restored. Each file is asked for by the window it belongs
        // to, and `opening` remembers which, so a slow read still lands there.
        let first = self.windows[0].id;
        let extra: Vec<session::WindowSession> = session
            .windows
            .into_iter()
            .enumerate()
            .filter(|(at, win)| *at + 1 < session::MAX_WINDOWS || win.has_unsaved())
            .map(|(_, win)| win)
            .collect();
        let mut restoring = vec![(
            first,
            session::WindowSession {
                // The top-level fields are the first window's.
                active: session.active,
                tabs: session.tabs,
                tree_roots: session.tree_roots,
                open: session.open,
                closed: session.closed,
                last_command: session.last_command,
                last_dir: session.last_dir,
                picked: session.picked,
                groups: session.groups,
                sidebar: session.sidebar,
                places: session.places,
                geometry: session.geometry,
            },
        )];
        self.searches = session.searches;
        self.searches.truncate(MAX_SEARCHES);
        for window in extra {
            // How it looks and behaves is not restored, because it is not
            // this window's: `settings.json` and `theme.json` have been read
            // already and answer for the program. What comes back is what
            // this window was *doing* — its tabs, its tree, its places.
            let id = self.open_window();
            // Where it goes and how big it comes back, given to it before it
            // is ever drawn: the frame loop builds a second window's viewport
            // from this, once, and the live rectangle is read back into
            // `geometry` from the frame after that.
            if let Some(win) = self.windows.iter_mut().find(|w| w.id == id) {
                win.placed = Some(window.geometry);
            }
            restoring.push((id, window));
        }
        // Those that were in front are asked for before all the others.
        for (id, window) in &restoring {
            self.window = *id;
            let fronts = window.tabs.iter().filter(|tab| tab.is_front);
            let active = window.active.and_then(|index| window.tabs.get(index));
            for path in active.into_iter().chain(fronts).filter_map(|tab| tab.path.clone()) {
                if self.doc_by_path(&path).is_none() {
                    self.open_path(path, w);
                }
            }
        }
        for (id, window) in restoring {
            self.window = id;
            // Where it was and how big, before the frame loop reads the live
            // rectangle back over it: a window that comes back *maximized* is
            // never asked what it un-maximizes to, so without this the shape
            // the user made would be lost by the first exit after it.
            self.win_mut().geometry = window.geometry;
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
            // The folders it was showing, and nothing else. There is no
            // project above them to install first, so the ordering that used
            // to matter here — a reset that had to happen before the roots
            // were added back — is gone with it.
            self.restore_tree(&window, w);
            self.win_mut().sidebar = window.sidebar;
            // Where its dialogs open.
            self.win_mut().last_dir = window.last_dir.clone();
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
            let mut groups = window.groups.checked();
            let scrolled = groups.ids().into_iter().map(|group| (group, groups.scroll(group)));
            self.win_mut().pending_tab_scroll = scrolled.filter(|(_, scroll)| *scroll > 0.0).collect();
            groups.ids().into_iter().for_each(|group| groups.set_scroll(group, 0.0));
            for tab in window.tabs {
                let before = self.win().tabs.len();
                let path = tab.path.clone();
                let (is_pinned, group, is_front) = (tab.is_pinned, tab.group, tab.is_front);
                let slot = |what| Slot { what, group, is_front, is_placed: false };
                // One more view of what is already asked for waits for it.
                if let Some(of) = tab.copy_of.or_else(|| self.restoring_at(path.as_deref()?)) {
                    let what = Restored::Copy { of, view: tab.view, is_pinned };
                    self.win_mut().pending_order.push(slot(what));
                    continue;
                }
                self.restore_tab(tab, w);
                let restored = match (self.win().tabs.len() > before, self.win().active_tab_id(), path) {
                    (true, Some(id), _) => Restored::Tab(id),
                    (_, _, Some(path)) => Restored::Path(path),
                    _ => Restored::Missing,
                };
                if let Restored::Tab(id) = restored {
                    self.pin_tabs(&[id], is_pinned);
                }
                self.win_mut().pending_order.push(slot(restored));
            }
            // Once every tab of it is known of: a group no tab is for goes.
            self.win_mut().groups = groups;
            // Nobody has been to those made on the way here, nor is one of them
            // in front until the one that was is there.
            let win = self.win_mut();
            win.visited.clear();
            if win.pending_active.is_some() {
                win.active_tab = None;
            }
            win.restored_front = win.active_tab_id();
        }
        self.window = first;
        // Nothing may be left over from a restore: a window whose tabs all
        // arrived synchronously has no read to land, so this is its only
        // chance to be pointed at the tab it was showing.
        self.settle_pending_active();
    }

    /// Which of the tabs this window has had back or asked for so far is of
    /// this file.
    fn restoring_at(&self, path: &Path) -> Option<usize> {
        self.win().pending_order.iter().position(|slot| match &slot.what {
            Restored::Path(at) => at == path,
            Restored::Tab(tab) => self.doc_of(*tab).and_then(|doc| doc.path.as_deref()) == Some(path),
            Restored::Copy { .. } | Restored::Missing => false,
        })
    }

    /// Whose file one outside every project on show is.
    fn sender_of(&self, path: &Path) -> Option<PathBuf> {
        self.senders.get(path).filter(|_| !self.worked_in(path)).cloned()
    }

    /// Put one tab of a session back in the current window: made on the spot,
    /// or a file asked for.
    pub(super) fn restore_tab(&mut self, tab: session::TabSession, w: &Workers) {
                // Git output: the command is what was kept, so it is asked
                // again. The tab appears at once holding the command line and
                // fills as the answer arrives — the same path a re-run takes,
                // and the reason what comes back is the truth now rather than
                // the truth when the editor was closed.
                if let Some(git) = tab.git {
                    self.restore_git_tab(git, &tab.view, w);
                    return;
                }
                // A find-files tab: the row comes back with what was typed in
                // it, and the walk is asked again — so what you left open is
                // what is there now rather than what was there when the editor
                // closed.
                if let Some(find) = tab.find {
                    self.restore_find_tab(find, &tab.view, w);
                    return;
                }
                if let Some(search) = tab.search {
                    self.restore_search_tab(search, w);
                    return;
                }
                // The scroll and the carets go in before the open, because the
                // read is asynchronous and by the time the file lands nothing
                // else remembers where this tab was looking. A buffer with no
                // path is placed straight after, since there is no path to
                // wait on.
                if let Some(path) = tab.path.clone() {
                    if let Some(encoding) = tab.encoding.as_deref().and_then(encoding::named) {
                        self.encodings_wanted.insert(path.clone(), encoding::Wanted { encoding, is_chosen: tab.is_encoding_chosen });
                    }
                    if tab.syntax.is_some() || !tab.indent.is_empty() {
                        self.choices_wanted.insert(path.clone(), (tab.syntax.clone(), tab.indent));
                    }
                    if let Some(sender) = tab.sender.clone() {
                        self.senders.insert(path.clone(), sender);
                    }
                    self.reopening.entry((self.window, path)).or_insert_with(|| Reopening { view: tab.view.clone(), at: None, is_pinned: tab.is_pinned, is_held: tab.is_held });
                }
                let pending = tab.path.is_none().then(|| tab.view.clone());
                match tab.text {
                    // Text of its own: the session file is where it lives, so
                    // it comes back from there and stays marked unsaved.
                    Some(text) => self.apply(
                        Action::RestoreBuffer { path: tab.path, text: text.to_string(), disk: tab.disk },
                        w,
                    ),
                    // Nothing but a path: it is its file, read like any other.
                    None => if let Some(path) = tab.path { self.apply(Action::OpenPath(path), w) },
                }
                // An untitled buffer is made synchronously, so its view is
                // right here — the tab that was just opened is the active one.
                if let Some(pending) = pending {
                    let id = self.win().active_tab_id();
                    let doc = id
                        .and_then(|id| self.views.get(&id))
                        .map(|view| view.doc);
                    if let Some(doc) = doc.and_then(|doc| self.docs.get_mut(doc)) {
                        doc.choose(tab.syntax.as_deref(), tab.indent);
                    }
                    let tab_width = doc
                        .and_then(|doc| self.docs.get(doc))
                        .map_or_else(|| self.settings().tab_width, |doc| self.tab_width(doc));
                    if let (Some(doc), Some(view)) = (
                        doc.and_then(|doc| self.docs.get(doc)),
                        id.and_then(|id| self.views.get_mut(&id)),
                    ) {
                        view.restore(&pending, doc, tab_width);
                    }
                }
    }

    /// Bring back a tab that was git output, by running its command again.
    ///
    /// Its buffer is made synchronously by the dispatch, so where it was
    /// looking is put back right here — there is no read to wait on, unlike a
    /// file. An operation this build no longer has simply does not come back,
    /// which is what an unknown command name means everywhere else.
    pub(super) fn restore_git_tab(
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
        self.git_dispatch(run, None, None, false, w);
        let Some(id) = self.win().active_tab_id() else {
            return;
        };
        let doc = self.views.get(&id).map(|v| v.doc);
        let tab_width = doc
            .and_then(|doc| self.docs.get(doc))
            .map_or_else(|| self.settings().tab_width, |doc| self.tab_width(doc));
        if let (Some(doc), Some(view_mut)) = (
            doc.and_then(|doc| self.docs.get(doc)),
            self.views.get_mut(&id),
        ) {
            view_mut.restore(view, doc, tab_width);
        }
    }

    /// A find-files tab from the session: the row it was asking with, and the
    /// walk asked again.
    ///
    /// Asked again for the reason a git tab is re-run: the answer is about the
    /// disk, and the disk has had the time the editor was closed to change. An
    /// empty query is a tab that never searched, and comes back the same way —
    /// a row with the caret in it and nothing found yet.
    pub(super) fn restore_find_tab(
        &mut self,
        find: session::FindSession,
        view: &session::ViewSession,
        w: &Workers,
    ) {
        let files = shelf::Files {
            mode: shelf::Match::from_name(&find.mode),
            case: find.case,
            roots: find.roots,
            generation: 0,
            found: 0,
            asked: std::sync::Arc::default(),
        };
        // No grab: several tabs come back at once, and each of them asking for
        // the keyboard would be a fight the last one wins. The window is being
        // restored, not typed into.
        let Some(id) = self.open_find_tab(files, find.query.clone(), false, w) else {
            return;
        };
        let doc = self.views.get(&id).map(|v| v.doc);
        let tab_width = doc
            .and_then(|doc| self.docs.get(doc))
            .map_or_else(|| self.settings().tab_width, |doc| self.tab_width(doc));
        if let (Some(doc), Some(view_mut)) = (
            doc.and_then(|doc| self.docs.get(doc)),
            self.views.get_mut(&id),
        ) {
            view_mut.restore(view, doc, tab_width);
        }
        if !find.query.is_empty() {
            self.run_find_files(id, w);
        }
    }

    /// A find-in-files tab from the session: the row, and the walk asked again,
    /// so what comes back is what the files say now. Where it was scrolled is
    /// not put back: the answer is new, and its lines are not the old ones.
    pub(super) fn restore_search_tab(&mut self, search: session::SearchSession, w: &Workers) {
        let find = shelf::Find {
            how: search.how,
            without: search.without,
            reach: search.reach,
            preserve: self.preserve_case,
            include: search.include,
            context: search.context,
            context_lines: search.context_lines.map(|lines| lines.min(crate::user::find::MAX_CONTEXT)),
            roots: search.roots,
            generation: 0,
            found: 0,
            files: 0,
            asked: std::sync::Arc::default(),
            resume: None,
            then_replace: false,
            unsaved: Vec::new(),
        };
        // No grab, for the reason a find-files tab takes none.
        let shelf = self.find_shelf(&find, search.query.clone(), search.replacement, false, false);
        let Some(id) = self.open_shelf_tab(find_title(&search.query), shelf, w) else {
            return;
        };
        if !search.query.is_empty() {
            self.run_find_in_files(id, w);
        }
    }

    /// A tab of the session that has just come back is not in front for that: the
    /// one the session was showing will be, or is the one somebody went to.
    pub(super) fn restored_behind(&mut self, front: Option<TabId>) {
        let win = self.win();
        if win.pending_order.is_empty() {
            return;
        }
        let landed = win.active_tab_id();
        let is_of_session = self.restored_ranks(win).get(win.active_tab.unwrap_or_default()).is_some_and(|rank| *rank < win.pending_order.len());
        // Nothing of the session is waited for once somebody has gone elsewhere.
        let is_left = win.pending_active.is_none() || front != win.restored_front;
        let win = self.win_mut();
        if is_left || !is_of_session {
            win.pending_active = None;
        }
        if is_of_session && (front.is_some() || !is_left) {
            win.active_tab = win.tabs.iter().position(|tab| Some(tab.id) == front);
        } else {
            win.restored_front = landed;
        }
    }

    /// Show the tab the session was showing as soon as it is there, and that of
    /// each group beside it.
    fn show_restored(&mut self, id: WindowId) {
        let Some(win) = self.win_by(id) else { return };
        let ranks = self.restored_ranks(win);
        let was_front = |rank: usize| win.pending_order.get(rank).is_some_and(|slot| slot.is_front);
        let fronts: Vec<TabId> = win.tabs.iter().zip(ranks).filter(|(tab, rank)| was_front(*rank) && !win.visited.contains(&tab.id)).map(|(tab, _)| tab.id).collect();
        let pending = self.pending_tab(win).filter(|_| win.active_tab.is_none() && win.is_coming_back());
        let Some(win) = self.win_by_mut(id) else { return };
        // Before those gone to meanwhile, which were seen later.
        win.visited.splice(0..0, fronts);
        if pending.is_some() {
            win.active_tab = win.tabs.iter().position(|tab| Some(tab.id) == pending);
            win.restored_front = pending;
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
    pub(super) fn settle_pending_active(&mut self) {
        let ids: Vec<WindowId> = self
            .windows
            .iter()
            .filter(|win| win.pending_active.is_some() || !win.pending_tab_scroll.is_empty() || !win.pending_order.is_empty())
            .map(|win| win.id)
            .collect();
        for id in ids {
            self.place_restored(id);
            self.restore_copies(id);
            self.place_restored(id);
            self.show_restored(id);
            // Another file is still on its way into this window; the tab it
            // becomes may be the one that was active, so the answer waits.
            if self.opening.values().any(|waiting| waiting.contains(&id)) {
                continue;
            }
            let Some(win) = self.win_by(id) else { continue };
            let ranks = self.restored_ranks(win);
            let Some(win) = self.win_by_mut(id) else { continue };
            let is_coming_back = win.is_coming_back();
            let index = win.pending_active.take().filter(|_| is_coming_back);
            let front = win.active_tab_id();
            let order = std::mem::take(&mut win.pending_order);
            if order.is_empty() {
                if let Some(index) = index.filter(|i| *i < win.tabs.len()) {
                    win.active_tab = Some(index);
                }
            } else {
                let mut ranked: Vec<(usize, Tab)> = ranks.into_iter().zip(win.tabs.drain(..)).collect();
                ranked.sort_by_key(|(rank, _)| *rank);
                // The tab it was showing, or the nearest before it when that
                // one did not come back: a file deleted while the editor was closed.
                let active = index.and_then(|index| {
                    ranked.iter().rposition(|(rank, _)| *rank <= index).or((!ranked.is_empty()).then_some(0))
                });
                win.tabs = ranked.into_iter().map(|(_, tab)| tab).collect();
                if is_coming_back && active.is_some() {
                    win.active_tab = active;
                } else {
                    win.active_tab = win.tabs.iter().position(|tab| Some(tab.id) == front);
                }
            }
            // The strip has its tabs now, so an offset means something again.
            // Whether it is more than they take up is the tab bar's to say,
            // and it clamps it on the frame it draws them.
            for (group, scroll) in std::mem::take(&mut win.pending_tab_scroll) {
                win.groups.set_scroll(group, scroll);
            }
        }
    }

    /// Where each tab of a restoring window stands in the session's order, by
    /// its index there; a tab the session did not name ranks after them all.
    pub(super) fn restored_ranks(&self, win: &Window) -> Vec<usize> {
        let order = &win.pending_order;
        let mut claimed = vec![false; order.len()];
        win.tabs
            .iter()
            .map(|tab| {
                let path = self.views.get(&tab.id).and_then(|v| self.docs.get(v.doc)).and_then(|d| d.path.as_deref());
                let found = order.iter().enumerate().position(|(at, slot)| {
                    !claimed[at]
                        && match &slot.what {
                            Restored::Tab(id) => *id == tab.id,
                            Restored::Path(want) => path == Some(want.as_path()),
                            Restored::Copy { .. } | Restored::Missing => false,
                        }
                });
                match found {
                    Some(at) => {
                        claimed[at] = true;
                        at
                    }
                    None => order.len(),
                }
            })
            .collect()
    }

    /// The tab a restoring window will show once it settles, if it is in the strip yet.
    pub(super) fn pending_tab(&self, win: &Window) -> Option<TabId> {
        let index = win.pending_active?;
        if win.pending_order.is_empty() {
            return win.tabs.get(index).map(|tab| tab.id);
        }
        let ranks = self.restored_ranks(win);
        win.tabs.iter().zip(ranks).find(|(_, rank)| *rank == index).map(|(tab, _)| tab.id)
    }
}
