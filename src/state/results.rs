//! A tab of results, linked to the files its lines are from.

use super::*;

impl AppState {
    /// Every tab of results `of` answers for. Looked for in the tabs and the
    /// popups, which one is always in, and not in the documents: a replace
    /// over a tree holds thousands of those open.
    fn results_where(&self, of: impl Fn(&Linked) -> bool) -> Vec<DocId> {
        let mut found: Vec<DocId> = Vec::new();
        let shown = self.windows.iter().flat_map(|win| {
            win.tabs.iter().map(|tab| tab.id).chain(win.popups.iter().map(|popup| popup.id))
        });
        for doc in shown.filter_map(|view| self.views.get(&view)).map(|view| view.doc) {
            let linked = self.docs.get(doc).and_then(|d| d.linked.as_deref());
            if linked.is_some_and(&of) && !found.contains(&doc) {
                found.push(doc);
            }
        }
        found
    }

    /// Every tab of results showing lines of `doc`.
    pub(super) fn linking_docs(&self, doc: DocId) -> Vec<DocId> {
        self.results_where(|linked| linked.links(doc))
    }

    /// Apply edits worked out by a tab's links to the tab itself, and carry
    /// its views along. The one way a tab of results' text changes after the
    /// walk has written it.
    pub(super) fn apply_to_results(&mut self, results: DocId, edits: &[Edit]) {
        if edits.is_empty() {
            return;
        }
        let Some(doc) = self.docs.get_mut(results) else { return };
        doc.apply_edits(edits);
        self.follow_views(None, results, edits);
    }

    /// Map edits made to `doc` through a tab's links and apply them to the
    /// tab's text, while its links are out of it. Returns what was applied.
    pub(super) fn map_into(results: &mut Document, linked: &mut Linked, doc: DocId, text: &Rope, edits: &[Edit]) -> Vec<Edit> {
        let mut out = Vec::new();
        for edit in edits {
            for mapped in linked.source_edit(doc, edit) {
                results.apply_edit(&mapped);
                out.push(mapped);
            }
        }
        for mapped in linked.settle(doc, text, &results.text) {
            results.apply_edit(&mapped);
            out.push(mapped);
        }
        out
    }

    /// Carry edits made to `doc` onto every tab of results showing lines of
    /// it, but `except`. `edits` are in the order they were applied.
    pub(super) fn mirror(&mut self, doc: DocId, edits: &[Edit], except: Option<DocId>) {
        let results: Vec<DocId> = self.linking_docs(doc).into_iter().filter(|id| Some(*id) != except).collect();
        if results.is_empty() {
            return;
        }
        let Some(text) = self.docs.get(doc).map(|d| d.text.clone()) else { return };
        for id in results {
            let Some(document) = self.docs.get_mut(id) else { continue };
            let Some(mut linked) = document.linked.take() else { continue };
            let applied = Self::map_into(document, &mut linked, doc, &text, edits);
            document.linked = Some(linked);
            if !applied.is_empty() {
                self.follow_views(None, id, &applied);
            }
        }
    }

    /// `doc` has just become a file's buffer, or was one already when a search
    /// found lines in it: every tab of results showing those lines links them
    /// to it, and holds it open in a view of its own.
    pub(super) fn link_doc(&mut self, doc: DocId) {
        if let Some(path) = self.docs.get(doc).and_then(|doc| doc.path.clone()) {
            self.link_doc_as(doc, &path);
        }
    }

    /// The same for what a search called `path`: a buffer without a file has
    /// only the name the search gave it.
    pub(super) fn link_doc_as(&mut self, doc: DocId, path: &Path) {
        let Some(text) = self.docs.get(doc).map(|doc| doc.text.clone()) else { return };
        for id in self.results_where(|linked| linked.waits_for(path)) {
            let Some(mut linked) = self.docs.get_mut(id).and_then(|d| d.linked.take()) else { continue };
            let tab = self.docs[id].text.clone();
            let edits = linked.link(doc, path, &text, &tab);
            if let std::collections::hash_map::Entry::Vacant(slot) = linked.views.entry(doc) {
                let view = self.next_tab();
                self.views.insert(view, self.new_view(doc));
                slot.insert(view);
            }
            self.docs[id].linked = Some(linked);
            self.apply_to_results(id, &edits);
        }
    }

    /// Every tab of results lets go of `doc`: its lines there stay as they
    /// are, as lines of a file nothing has open, and the view each held it in
    /// goes.
    pub(super) fn unlink_doc(&mut self, doc: DocId, w: &Workers) {
        let Some(text) = self.docs.get(doc).map(|d| d.text.clone()) else { return };
        let mut views = Vec::new();
        for id in self.linking_docs(doc) {
            if let Some(linked) = self.docs.get_mut(id).and_then(|d| d.linked.as_mut()) {
                views.extend(linked.views.get(&doc).copied());
                linked.unlink(doc, &text);
            }
        }
        for view in views {
            self.release_view(view, w);
        }
    }

    /// Open files a tab of results needs, in views no tab shows. Each is
    /// claimed and read like any file; `FileLoaded` links it.
    pub(super) fn open_for_links(&mut self, results: DocId, paths: Vec<PathBuf>, w: &Workers) {
        // One without a file was in a buffer that is gone.
        for path in paths.into_iter().filter(|path| path.is_absolute()) {
            if let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut()) {
                linked.requested.insert(path.clone());
            }
            if let Some(doc) = self.doc_by_path(&path) {
                self.link_doc(doc);
                continue;
            }
            if self.opening.contains_key(&path) || !self.linking.insert(path.clone()) {
                continue;
            }
            w.ipc.claim(path);
        }
    }

    /// A caret went into lines of a file that is not open: open it, so the
    /// next keystroke there has a buffer to land in. Once per file per tab.
    pub(super) fn link_carets(&mut self, w: &Workers) {
        let Some(view) = self.focus() else { return };
        let Some(editor) = self.views.get(&view) else { return };
        let results = editor.doc;
        let Some(linked) = self.docs.get(results).and_then(|d| d.linked.as_deref()) else { return };
        // Asked after every action, so the common answers are the cheap ones.
        if linked.all_linked() || !linked.wants_opening() {
            return;
        }
        let wanted: Vec<PathBuf> = linked
            .closed_under(editor.carets())
            .into_iter()
            .filter(|path| !linked.requested.contains(path))
            .collect();
        if !wanted.is_empty() {
            self.open_for_links(results, wanted, w);
        }
    }

    /// The tab of results is going, or about to show a new answer: let go of
    /// the views holding its files. With `keep`, a file with unsaved work in
    /// it that nothing else shows becomes a tab of its own instead — a new
    /// search is not a reason to lose what was typed through the last one.
    /// Closing the tab is, once it has asked.
    pub(super) fn drop_links(&mut self, linked: linked::Linked, keep: bool, w: &Workers) -> usize {
        let mut surfaced = 0;
        for (doc, view) in linked.views {
            if keep && self.unsaved_alone(doc, view) {
                let last = self.win().tabs.len();
                self.win_mut().insert_tab(last, Tab { id: view, content: Box::new(EditorTab { chrome: Chrome::FULL }), is_pinned: false, group: GroupId::default() });
                surfaced += 1;
            } else {
                self.release_view(view, w);
            }
        }
        surfaced
    }

    /// Whether `doc` holds work nothing but `view` would keep.
    pub(super) fn unsaved_alone(&self, doc: DocId, view: TabId) -> bool {
        self.docs.get(doc).is_some_and(|d| d.is_dirty() && !d.read_only)
            && !self.views.iter().any(|(id, v)| *id != view && v.doc == doc)
    }

    /// The files a tab of results holds open whose unsaved work would go with
    /// it: the document, and the view holding it.
    pub(super) fn links_unsaved(&self, view: TabId) -> Vec<(DocId, TabId)> {
        let Some(results) = self.views.get(&view).map(|v| v.doc) else { return Vec::new() };
        // A second view of the results keeps them.
        if self.views.iter().any(|(id, v)| *id != view && v.doc == results) {
            return Vec::new();
        }
        self.results_unsaved(results)
    }

    /// The files a tab of results holds open with unsaved work nothing else
    /// would keep, whichever view of the results is asking.
    pub(super) fn results_unsaved(&self, results: DocId) -> Vec<(DocId, TabId)> {
        let Some(linked) = self.docs.get(results).and_then(|d| d.linked.as_deref()) else { return Vec::new() };
        linked
            .views
            .iter()
            .filter(|(doc, hidden)| self.unsaved_alone(**doc, **hidden))
            .map(|(doc, hidden)| (*doc, *hidden))
            .collect()
    }

    /// What a tab of results puts in the session: its files with unsaved work
    /// that no tab shows, each written once — by the first tab of results
    /// holding it, when two do.
    pub(super) fn session_unsaved(&self, results: DocId) -> Vec<(DocId, TabId)> {
        let Some(linked) = self.docs.get(results).and_then(|d| d.linked.as_deref()) else { return Vec::new() };
        let in_tabs: HashSet<DocId> = self
            .windows
            .iter()
            .flat_map(|win| win.tabs.iter().map(|t| t.id).chain(win.popups.iter().map(|p| p.id)))
            .filter_map(|id| self.views.get(&id).map(|v| v.doc))
            .collect();
        let first_holder = |doc: DocId| self.results_where(|l| l.views.contains_key(&doc)).into_iter().min();
        linked
            .views
            .iter()
            .filter(|(doc, _)| {
                self.docs.get(**doc).is_some_and(|d| d.is_dirty() && !d.read_only)
                    && !in_tabs.contains(*doc)
                    && first_holder(**doc) == Some(results)
            })
            .map(|(doc, view)| (*doc, *view))
            .collect()
    }

    /// Whether any file a tab of results shows lines of has unsaved changes:
    /// the tab's dirty mark.
    pub fn results_dirty(&self, results: DocId) -> bool {
        self.docs
            .get(results)
            .and_then(|d| d.linked.as_deref())
            .is_some_and(|linked| linked.docs().any(|doc| self.docs.get(doc).is_some_and(|d| d.is_dirty())))
    }

    /// Save every file a tab of results changed. Returns the paths written.
    pub(super) fn save_links(&mut self, results: DocId, w: &Workers) -> Vec<PathBuf> {
        let views: Vec<(PathBuf, TabId)> = self
            .docs
            .get(results)
            .and_then(|d| d.linked.as_deref())
            .map(|linked| {
                linked
                    .views
                    .iter()
                    .filter_map(|(doc, view)| {
                        let d = self.docs.get(*doc)?;
                        (d.is_dirty() && !d.read_only).then(|| Some((d.path.clone()?, *view))).flatten()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut saved = Vec::new();
        for (path, view) in views {
            self.save_view(view, w, false, true);
            saved.push(path);
        }
        saved
    }

    /// Where a caret of the tab of results is in the files, grouped by file.
    pub(super) fn carets_in_files(&self, results: DocId, carets: &[Caret]) -> HashMap<DocId, Vec<Caret>> {
        let mut out: HashMap<DocId, Vec<Caret>> = HashMap::new();
        let Some(linked) = self.docs.get(results).and_then(|d| d.linked.as_deref()) else { return out };
        for caret in carets {
            if let (Some((doc, cursor)), Some((at, anchor))) = (linked.to_source(caret.cursor), linked.to_source(caret.anchor))
                && doc == at
            {
                out.entry(doc).or_default().push(Caret { cursor, anchor, ..*caret });
            }
        }
        out
    }

    /// An edit typed into a tab of results, passed on to the files it shows.
    ///
    /// The ordinary path has applied `edits` to the tab; they are taken back
    /// first, since the tab only ever says what its files say. Each is mapped
    /// to its file and applied there, and comes back onto the tab through
    /// `mirror` like an edit made anywhere else. One transaction per file, and
    /// one step of the tab's own undo for all of them.
    pub(super) fn edit_linked(
        &mut self,
        tab: TabId,
        results: DocId,
        edits: Vec<Edit>,
        (before, after): (Vec<Caret>, Vec<Caret>),
        group: history::Grouping,
        w: &Workers,
    ) {
        let Some(doc) = self.docs.get_mut(results) else { return };
        for edit in edits.iter().rev() {
            doc.apply_edit(&edit.inverse());
        }
        let Some(mut linked) = doc.linked.take() else { return };
        let plan = linked.plan(&edits);
        self.docs[results].linked = Some(linked);
        let plan = match plan {
            Ok(plan) => plan,
            Err(refused) => {
                if let Some(view) = self.views.get_mut(&tab) {
                    view.set_carets(before);
                }
                match refused {
                    linked::Refused::Outside => self.set_status("only the lines of files can be edited here"),
                    linked::Refused::Closed(paths) => {
                        let count = paths.len();
                        self.open_for_links(results, paths, w);
                        self.set_status(match count {
                            1 => "that file is still opening".to_string(),
                            n => format!("{n} files are still opening"),
                        });
                    }
                }
                return;
            }
        };
        let carets_before = self.carets_in_files(results, &before);
        // Each edit lands in its file, and the table follows it before the
        // next one is mapped; the views of every file, and the tab's, follow
        // once at the end rather than once per caret.
        let Some(mut linked) = self.docs.get_mut(results).and_then(|d| d.linked.take()) else { return };
        let mut order: Vec<DocId> = Vec::new();
        let mut made: HashMap<DocId, (u64, usize, Vec<Edit>)> = HashMap::new();
        let mut shown: Vec<Edit> = Vec::new();
        for (edit, (doc, index, at)) in edits.iter().zip(plan) {
            let Some(start) = linked.source_of(index, at) else { continue };
            let mapped = Edit { start, removed: edit.removed.clone(), inserted: edit.inserted.clone() };
            let Some(document) = self.docs.get_mut(doc) else { continue };
            let (_, _, list) = made.entry(doc).or_insert_with(|| {
                order.push(doc);
                (document.history.state(), document.history.steps().len(), Vec::new())
            });
            document.apply_edit(&mapped);
            let onto_tab = linked.source_edit(doc, &mapped);
            list.push(mapped);
            if let Some(tab_doc) = self.docs.get_mut(results) {
                for e in onto_tab {
                    tab_doc.apply_edit(&e);
                    shown.push(e);
                }
            }
        }
        for doc in &order {
            let Some(text) = self.docs.get(*doc).map(|d| d.text.clone()) else { continue };
            let Some(tab_doc) = self.docs.get_mut(results) else { continue };
            for e in linked.settle(*doc, &text, &tab_doc.text) {
                tab_doc.apply_edit(&e);
                shown.push(e);
            }
        }
        if let Some(tab_doc) = self.docs.get_mut(results) {
            tab_doc.linked = Some(linked);
        }
        for doc in &order {
            if let Some((_, _, list)) = made.get(doc) {
                let list = list.clone();
                self.follow_views(None, *doc, &list);
                self.mirror(*doc, &list, Some(results));
            }
        }
        // The typing view's own carets are `after`, set below.
        self.follow_views(Some(tab), results, &shown);
        let len = self.docs.get(results).map_or(0, |d| d.len_chars());
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.iter().map(|c| c.clamped(len)).collect());
        }
        let carets_after = self.carets_in_files(results, &after);
        let flat = |carets: &HashMap<DocId, Vec<Caret>>| -> Vec<(DocId, Caret)> {
            carets.iter().flat_map(|(doc, list)| list.iter().map(|c| (*doc, *c))).collect()
        };
        let mut step = linked::Step { docs: Vec::new(), before: flat(&carets_before), after: flat(&carets_after) };
        let mut joined = Vec::new();
        for doc in order {
            let Some((was, depth, list)) = made.remove(&doc) else { continue };
            let src_before = carets_before.get(&doc).cloned().unwrap_or_default();
            let src_after = carets_after.get(&doc).cloned().unwrap_or_default();
            self.record(doc, Transaction::new(Carets::Of(tab, src_before, src_after), list), group);
            let Some(history) = self.docs.get(doc).map(|d| &d.history) else { continue };
            let now = history.state();
            if history.steps().len() == depth && depth > 0 {
                joined.push((doc, was, now));
            }
            step.docs.push(linked::Took { doc, was, now });
            self.request_highlight(doc, w);
            self.notify_lsp_change(doc, w);
        }
        if let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut()) {
            linked.record(step, &joined);
        }
        self.request_highlight(results, w);
    }

    /// Undo or redo in a tab of results: the last step made through it, in
    /// every file it changed — but only in a file where that step is still
    /// the last thing done, so a later edit made in the file's own tab is
    /// never what this takes back. Those files are named and left alone.
    pub(super) fn undo_linked(&mut self, tab: TabId, results: DocId, undo: bool, w: &Workers) {
        // A step whose files have all been closed since has nothing left to
        // take back: it goes, and the one under it is the one undone.
        let step = loop {
            let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut()) else { break None };
            let Some(step) = (match undo {
                true => linked.undo.pop(),
                false => linked.redo.pop(),
            }) else {
                break None;
            };
            if step.docs.iter().any(|took| self.docs.contains_key(took.doc)) {
                break Some(step);
            }
        };
        let Some(mut step) = step else {
            self.set_status(if undo { "nothing to undo" } else { "nothing to redo" });
            return;
        };
        // The carets of the view asking are the step's, set below: down to
        // one while the files move, so following thousands of edits is not
        // done for carets about to be replaced.
        let had = self.views.get(&tab).map(|v| v.carets().to_vec()).unwrap_or_default();
        if let Some(view) = self.views.get_mut(&tab) {
            view.collapse();
        }
        let mut skipped: Vec<String> = Vec::new();
        let mut done_any = false;
        for took in step.docs.iter_mut() {
            let Some(doc) = self.docs.get_mut(took.doc) else { continue };
            let on_top = match undo {
                true => doc.history.state() == took.now,
                false => doc.history.state() == took.was && doc.history.next_state() == Some(took.now),
            };
            let done = on_top.then(|| if undo { doc.undo() } else { doc.redo() }).flatten();
            let Some((_, edits)) = done else {
                skipped.push(doc.title());
                continue;
            };
            if undo {
                took.was = doc.history.state();
            }
            done_any = true;
            self.follow_edits(None, took.doc, &edits);
            self.request_highlight(took.doc, w);
            self.notify_lsp_change(took.doc, w);
        }
        // Nothing could be taken back: the step stays where it was, for when
        // what is on top of it in those files has been undone first.
        if !done_any && let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(had.clone());
        }
        if !done_any {
            if let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut()) {
                match undo {
                    true => linked.undo.push(step),
                    false => linked.redo.push(step),
                }
            }
            self.set_status(format!("changed since in its own tab, undo there first: {}", skipped.join(", ")));
            return;
        }
        let len = self.docs.get(results).map_or(0, |d| d.len_chars());
        let carets = self
            .docs
            .get(results)
            .and_then(|d| d.linked.as_deref())
            .map(|linked| linked.carets_to_tab(if undo { &step.before } else { &step.after }))
            .filter(|carets| !carets.is_empty())
            .unwrap_or_else(|| had.iter().map(|c| c.clamped(len)).collect());
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(carets);
        }
        if let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut()) {
            match undo {
                true => linked.redo.push(step),
                false => linked.undo.push(step),
            }
        }
        if !skipped.is_empty() {
            self.set_status(format!("left alone, changed since: {}", skipped.join(", ")));
        }
        self.request_highlight(results, w);
    }

    /// Replace All over a tab of results, once every file it shows is open.
    pub(super) fn replace_when_ready(&mut self, w: &Workers) {
        // The files still to come, which is what the row counts down.
        let left = self.linking.len() + self.opening.len();
        let ready: Vec<(DocId, TabId)> = self
            .results_where(|linked| linked.replacing.is_some())
            .into_iter()
            .filter_map(|id| {
                let linked = self.docs.get_mut(id)?.linked.as_deref_mut()?;
                let (view, task) = linked.replacing.as_mut()?;
                task.reach(task.total().saturating_sub(left as u64), task.total(), String::new);
                let view = *view;
                // Still being read, for this tab or for a tab of its own. Asked
                // of what is being read, not of every excerpt: this runs on
                // every file that lands while thousands are opened to replace.
                let pending = self.linking.iter().chain(self.opening.keys()).any(|path| linked.waits_for(path));
                (!pending).then_some((id, view))
            })
            .collect();
        for (results, view) in ready {
            if let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut()) {
                linked.replacing = None;
            }
            self.replace_linked(results, view, w);
        }
    }

    /// Every match in every block, replaced in its file: one transaction per
    /// file and one step of the tab's undo. The files are left unsaved.
    pub(super) fn replace_linked(&mut self, results: DocId, view: TabId, w: &Workers) {
        let Some(shelf) = self.shelves.get(&view) else { return };
        let replacement = shelf.replacement().to_string();
        let preserve = shelf.find().is_some_and(|f| f.preserve);
        let Some(linked) = self.docs.get(results).and_then(|d| d.linked.as_deref()) else { return };
        let replacement = linked.pattern.replacement(&replacement, preserve);
        let left = linked.closed().len();
        // Two blocks an edit made overlap must not replace one match twice.
        let mut places: Vec<(DocId, Vec<(usize, usize)>)> = Vec::new();
        let mut slot_of: HashMap<DocId, usize> = HashMap::new();
        for (doc, start, end) in linked.blocks() {
            let slot = *slot_of.entry(doc).or_insert_with(|| {
                places.push((doc, Vec::new()));
                places.len() - 1
            });
            places[slot].1.push((start, end));
        }
        let mut splices: Vec<(DocId, Vec<crate::workers::format::Splice>)> = Vec::new();
        for (doc, mut blocks) in places {
            let Some(document) = self.docs.get(doc) else { continue };
            blocks.sort_unstable();
            let mut disjoint: Vec<(usize, usize)> = Vec::with_capacity(blocks.len());
            for (start, end) in blocks {
                match disjoint.last_mut() {
                    Some(last) if start <= last.1 => last.1 = last.1.max(end),
                    _ => disjoint.push((start, end)),
                }
            }
            let search = needle::Search { pattern: linked.pattern.clone(), within: Some(disjoint.into()) };
            let found = search.replacements(&document.text, None, &replacement);
            let list = found
                .into_iter()
                .map(|((start, end), text)| crate::workers::format::Splice { start, end, text: editing::ended(text, document.line_ending) })
                .collect();
            splices.push((doc, list));
        }
        let before = self.views.get(&view).map(|v| v.carets().to_vec()).unwrap_or_default();
        let before: Vec<(DocId, Caret)> = self
            .carets_in_files(results, &before)
            .into_iter()
            .flat_map(|(doc, list)| list.into_iter().map(move |c| (doc, c)))
            .collect();
        let mut step = linked::Step { docs: Vec::new(), before: before.clone(), after: before };
        let mut files = 0;
        for (doc, list) in splices {
            if list.is_empty() {
                continue;
            }
            let Some(was) = self.docs.get(doc).map(|d| d.history.state()) else { continue };
            self.apply_splices(doc, &list, w);
            let Some(now) = self.docs.get(doc).map(|d| d.history.state()) else { continue };
            if now != was {
                files += 1;
                step.docs.push(linked::Took { doc, was, now });
            }
        }
        if !step.docs.is_empty()
            && let Some(linked) = self.docs.get_mut(results).and_then(|d| d.linked.as_mut())
        {
            linked.record(step, &[]);
        }
        let mut said = match files {
            0 => "nothing left to replace".to_string(),
            files => format!("replaced in {}, unsaved: save this tab to write", found::plural(files, "file", "files")) + if files == 1 { " it" } else { " them" },
        };
        if left > 0 {
            said.push_str(&format!("; {left} could not be opened and were left alone"));
        }
        self.set_status(said);
    }

    /// Files under a moved path: the excerpts of them, and the headers
    /// naming them, follow.
    pub(super) fn links_moved(&mut self, moved: &impl Fn(&Path) -> Option<PathBuf>) {
        let results: Vec<DocId> = self.docs.iter().filter(|(_, d)| d.linked.is_some()).map(|(id, _)| id).collect();
        for id in results {
            let Some(mut linked) = self.docs.get_mut(id).and_then(|d| d.linked.take()) else { continue };
            let tab = self.docs[id].text.clone();
            let edits = linked.moved(moved, &tab);
            self.docs[id].linked = Some(linked);
            self.apply_to_results(id, &edits);
        }
    }

    /// `stale` is about to be merged into `keep`: the excerpts linked to it
    /// let go, keeping what they show, and the view holding it for each tab
    /// now holds `keep` — `link_doc` takes them up again under its path.
    pub(super) fn links_absorbed(&mut self, stale: DocId, keep: DocId, w: &Workers) {
        let Some(text) = self.docs.get(stale).map(|d| d.text.clone()) else { return };
        let mut extra = Vec::new();
        for id in self.linking_docs(stale) {
            let Some(linked) = self.docs.get_mut(id).and_then(|d| d.linked.as_mut()) else { continue };
            let hidden = linked.views.remove(&stale);
            linked.unlink(stale, &text);
            match hidden {
                Some(view) if linked.views.contains_key(&keep) => extra.push(view),
                Some(view) => {
                    linked.views.insert(keep, view);
                }
                None => {}
            }
        }
        for view in extra {
            if let Some(editor) = self.views.get_mut(&view) {
                editor.doc = keep;
            }
            self.release_view(view, w);
        }
    }

    /// The walk has found a great many matches: keep going, or stop with what
    /// is there. Stop is the answer Enter gives, since it loses nothing.
    pub(super) fn search_paused(&mut self, generation: u64, matches: usize) {
        let Some(view) = self.find_view(generation) else {
            return;
        };
        self.ask(dialog::Dialog {
            title: "Keep searching?".into(),
            message: format!("{matches} matches found so far. The tab gets heavier to edit as it grows."),
            buttons: vec![
                dialog::Button::new("Continue", Action::ResumeSearch { view, go: true }),
                dialog::Button::new("Stop", Action::ResumeSearch { view, go: false }),
            ],
            paths: Vec::new(),
            default: 1,
            cancel: 1,
        });
    }

    pub(super) fn resume_search(&mut self, view: TabId, go: bool) {
        if !go {
            self.stop_shelf(view);
            return;
        }
        let Some(find) = self.shelves.get(&view).and_then(|s| s.find()) else {
            return;
        };
        // A walk that has gone (asked again, stopped) has dropped its end of
        // the channel, and then there is nothing left to tell.
        if find.resume.as_ref().is_some_and(|resume| resume.send(true).is_ok()) {
            self.set_status(format!("{} matches…", find.found));
        }
    }

    /// The question Replace All answers, as the row asks it now.
    pub(super) fn find_asked(&self, view: TabId) -> Option<found::Asked> {
        let shelf = self.shelves.get(&view)?;
        let find = shelf.find()?;
        let mut roots = find.roots.clone();
        if roots.is_empty() {
            roots.extend(self.folders());
        }
        Some(found::Asked {
            query: shelf.query().to_string(),
            how: find.how,
            without: find.without,
            reach: find.reach,
            include: find.include.clone(),
            roots,
        })
    }

    /// Replace every match the row is about.
    ///
    /// Over one file it is done at once: the buffer's undo takes it back. Over
    /// folders it changes many files, so it is only ever done to the hits on
    /// screen — searched first when they are not the answer to the question
    /// on the row — and only after asking. Undo in the tab of results takes it
    /// back.
    pub(super) fn replace_all(&mut self, view: TabId, w: &Workers) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        if shelf.buffer().is_some() {
            self.replace_in_file(view, w);
            return;
        }
        if shelf.find().is_none() {
            return;
        }
        if shelf.query().is_empty() {
            self.set_status("nothing to replace");
            return;
        }
        if shelf.find().is_some_and(|find| find.without) {
            self.set_status("nothing to replace: these are the files without it");
            return;
        }
        let busy = shelf.busy;
        let answered = self
            .results_doc(view)
            .and_then(|doc| self.docs[doc].linked.as_ref())
            .is_some_and(|linked| Some(&linked.asked) == self.find_asked(view).as_ref());
        if busy || !answered {
            if !answered {
                self.run_find_in_files(view, w);
            }
            // Refused: a pattern that does not compile, which has been said.
            let Some(shelf) = self.shelves.get_mut(&view).filter(|shelf| shelf.busy) else { return };
            if let shelf::Kind::Find(find) = &mut shelf.kind {
                find.then_replace = true;
            }
            self.set_status("searching first: Replace All asks when the results are in");
            return;
        }
        self.ask_replace_all(view);
    }

    pub(super) fn ask_replace_all(&mut self, view: TabId) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        let Some(find) = shelf.find() else {
            return;
        };
        if find.found == 0 {
            self.set_status("nothing to replace");
            return;
        }
        let message = format!(
            "Replace {} with \"{}\" in {}? Each file is changed in memory and left unsaved: save this tab to write them all, or undo here to take it back.",
            found::count(find.found, find.files),
            shelf.replacement(),
            self.scope_words(&find.roots),
        );
        self.ask(dialog::Dialog::confirm(
            "Replace in files?",
            message,
            dialog::Button::new("Replace All", Action::ConfirmReplaceAll { view }),
        ));
    }

    /// Replace every match the tab of results shows, in the files themselves:
    /// the ones not open yet are opened first, and the replacing waits for
    /// them (`replace_when_ready`).
    pub(super) fn confirm_replace_all(&mut self, view: TabId, w: &Workers) {
        let Some(doc_id) = self.results_doc(view) else {
            return;
        };
        let Some(asked) = self.find_asked(view) else {
            return;
        };
        // The row may have changed under the dialog.
        let Some(linked) = self.docs.get_mut(doc_id).and_then(|d| d.linked.as_mut()) else {
            return;
        };
        if linked.asked != asked {
            self.set_status("the results are for another question: search again first");
            return;
        }
        let closed = linked.closed();
        let work = progress::Work::new("Opening files to replace in").total(closed.len() as u64).passing();
        linked.replacing = Some((view, work.start(&w.actions)));
        if !closed.is_empty() {
            self.set_status(format!("opening {} files to replace in…", closed.len()));
            self.open_for_links(doc_id, closed, w);
        }
        self.replace_when_ready(w);
    }

    /// Open the line each caret of a tab of results is on, at the caret's
    /// column. Every caret's line is opened; the primary's last, so it is the
    /// one in front. A header or a gap opens the first line after it.
    pub(super) fn open_found(&mut self, view: TabId, w: &Workers) {
        let Some(doc) = self.results_doc(view).and_then(|doc| self.docs.get(doc)) else {
            return;
        };
        let Some(linked) = doc.linked.as_deref() else {
            return;
        };
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let column = |pos: usize| {
            let pos = pos.min(doc.len_chars());
            let line = doc.text.char_to_line(pos);
            (line, pos - doc.text.line_to_char(line))
        };
        let primary = column(editor.cursor());
        let mut rows: Vec<(usize, usize)> = editor.carets().iter().map(|caret| column(caret.cursor)).collect();
        rows.retain(|row| row.0 != primary.0);
        rows.dedup_by_key(|row| row.0);
        rows.push(primary);
        let text_of = |id: DocId| self.docs.get(id).map(|d| d.text.clone());
        let places: Vec<(PathBuf, usize, usize)> = rows
            .into_iter()
            .filter_map(|(row, col)| {
                let inside = linked.line_in(&doc.text, row).is_some();
                let (path, line) = linked.place(&doc.text, row, text_of)?;
                Some((path, line, if inside { col } else { 0 }))
            })
            .collect();
        if places.is_empty() {
            self.set_status("not on a line of a file");
            return;
        }
        let unsaved = self.shelves.get(&view).and_then(|s| s.find()).map(|find| find.unsaved.clone()).unwrap_or_default();
        for (path, line, col) in places {
            let doc = unsaved.iter().find(|(name, _)| *name == path).map(|(_, doc)| *doc);
            // A name alone is of a buffer without a file, open still or not.
            if doc.is_some() || !path.has_root() {
                self.show_unsaved(doc, (line, col), w);
                continue;
            }
            self.apply(
                Action::RevealLocation { path, line, col, utf16: false, from: None },
                w,
            );
        }
    }

    /// Go to a place in a buffer without a file, in the tab it is in.
    fn show_unsaved(&mut self, doc: Option<DocId>, (line, col): (usize, usize), w: &Workers) {
        let shows = |tab: &Tab| doc.is_some() && self.views.get(&tab.id).map(|view| view.doc) == doc;
        let found = self.windows.iter().find_map(|win| Some((win.id, win.tabs.iter().position(shows)?)));
        let Some((window, index)) = found else { return self.set_status("that one is closed, and was never saved") };
        if window != self.window {
            self.window = window;
            self.should_raise = Some(window);
        }
        self.select_tab(index, w);
        let Some(tab) = self.active_tab_id() else { return };
        let Some(text) = self.doc_of(tab).map(|doc| &doc.text) else { return };
        let start = text.line_to_char(line.min(text.len_lines().saturating_sub(1)));
        let pos = (start + col).min(text.len_chars());
        self.apply(Action::PlaceCursor { tab, pos, extend: false }, w);
    }
}
