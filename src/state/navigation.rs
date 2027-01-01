//! Where the caret has been, and going somewhere else: jumps, links, diagnostics.

use super::*;

/// The largest text compared with git as it is typed in, in bytes.
const COMPARED: usize = 4 << 20;

impl AppState {
    /// The place the keyboard is. `None` when nothing has it, which is a
    /// window with no tabs in it.
    ///
    /// The primary caret, deliberately: this is what the view follows and what
    /// the status bar reports, and a *place* is one of those — an arrangement
    /// of forty carets is not somewhere you can come back to, it is something
    /// you were doing at a place. The third rule's two uses, exactly.
    pub(super) fn here(&self) -> Option<Spot> {
        let view = self.focus()?;
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let pos = editor.cursor();
        Some(Spot {
            view,
            doc: editor.doc,
            pos,
            line: doc.line_of(pos),
            version: doc.version,
        })
    }

    /// Whether an entry on the trail names the region the caret is in now.
    ///
    /// One line lookup on one document per call, and it is called against the
    /// head once per action — the pass over the whole trail happens only when
    /// the region changes, which is a jump.
    pub(super) fn same_region(&self, place: &jumps::Place, now: &Spot, path: Option<&Path>) -> bool {
        match &place.at {
            // The document, not the view: two views of one file are two ways
            // of looking at the same place, and a trail with the place twice
            // on it once per window pane is the repetition this is here to
            // stop.
            jumps::At::Open { view, pos } => {
                self.views.get(view).is_some_and(|v| v.doc == now.doc)
                    && self.docs.get(now.doc).is_some_and(|d| {
                        d.line_of(*pos).abs_diff(now.line) < self.settings().place_lines
                    })
            }
            jumps::At::Closed { path: p, line } => {
                path == Some(p.as_path()) && line.abs_diff(now.line) < self.settings().place_lines
            }
        }
    }

    /// The trail of the window the caret is in, taken out for the length of
    /// one question so the answer may read the documents it is about. A `Vec`
    /// moved twice, and nothing may look at the trail in between.
    pub(super) fn with_trail<R>(&mut self, f: impl FnOnce(&mut jumps::Trail, &AppState) -> R) -> Option<R> {
        let id = self.window;
        let mut trail = std::mem::take(&mut self.win_by_mut(id)?.jumps);
        let out = f(&mut trail, self);
        if let Some(win) = self.win_by_mut(id) {
            win.jumps = trail;
        }
        Some(out)
    }

    /// The caret is somewhere: tell the trail, and let it decide whether that
    /// somewhere is a place.
    ///
    /// The two facts it cannot work out for itself are worked out here, and
    /// neither needs to know which action ran — a rule that has to be taught
    /// the name of every command is a rule the next command forgets.
    /// *Far* is a line count: a move of more than a screenful in one action is
    /// a goto, a search hit, a click across the file or a tab switch, whatever
    /// spelled it. *Edited* is the document's version moving under us.
    ///
    /// Both rest on one thing: the keyboard only ever moves *inside* an
    /// action, so the pair of readings around one is the whole of what
    /// happened. Move the focus outside `apply` — open a tab straight from a
    /// worker, say — and the action after it reads the same place twice, calls
    /// it a step rather than a jump, and drops the place that was left as
    /// somewhere passed through. Everything that opens a tab goes through an
    /// action already; the two calls that do not (`open_blank` at startup)
    /// happen before there is a place to lose.
    pub(super) fn note_jump(&mut self, before: Option<Spot>) {
        // A window putting its tabs back is not somebody going anywhere. Each
        // file lands as the active tab so the next one goes after it, so a
        // session of twelve files would otherwise write twelve places nobody
        // visited over the ones the session was keeping — and back would walk
        // the restore instead of the work. `pending_active` is set for exactly
        // as long as a window is coming back.
        if self.win().pending_active.is_some() {
            return;
        }
        let Some(now) = self.here() else { return };
        let same_doc = before.as_ref().is_some_and(|b| b.doc == now.doc);
        // Arriving from another file — or from nothing — is arriving: a place
        // you were taken to deliberately, and the one you came from is on the
        // trail already.
        let far = !same_doc || before.as_ref().is_some_and(|b| b.line.abs_diff(now.line) >= JUMP_LINES);
        let edited = same_doc && before.as_ref().is_some_and(|b| b.version != now.version);
        let path = self.docs.get(now.doc).and_then(|d| d.path.clone());
        let at = jumps::At::Open {
            view: now.view,
            pos: now.pos,
        };
        // A preference, per the eighth rule: how big a place is is a choice
        // about the editor. The trail it feeds is still the window's.
        let dwell = std::time::Duration::from_millis(self.settings().place_dwell_ms);
        self.with_trail(|trail, state| {
            trail.note(
                at,
                &|place: &jumps::Place| state.same_region(place, &now, path.as_deref()),
                far,
                edited,
                dwell,
            );
        });
    }

    /// Walk the trail: one list, whichever file the place is in.
    ///
    /// `across` skips the places in the file we are in, which is the other
    /// question worth asking — "the file I was in before this one" — and is
    /// the same list read past a few entries rather than a second list that
    /// could disagree with it.
    pub(super) fn navigate(&mut self, back: bool, across: bool, edits: bool, w: &Workers) {
        let now = self.here();
        let doc = now.map(|s| s.doc);
        let path = doc.and_then(|doc| self.docs.get(doc)).and_then(|d| d.path.clone());
        let target = self.with_trail(|trail, state| {
            let ours = |place: &jumps::Place| match &place.at {
                jumps::At::Open { view, .. } => state.views.get(view).map(|v| v.doc) == doc,
                jumps::At::Closed { path: p, .. } => Some(p.as_path()) == path.as_deref(),
            };
            // A place in a view this window does not hold is not somewhere it
            // can go: the tab was dragged next door, where going back to it is
            // that window's to do. A file is always reachable — opening one is
            // what `open_path` is for, whether or not anything holds it now.
            let reachable = |place: &jumps::Place| match &place.at {
                jumps::At::Open { view, .. } => state.shows_view(*view),
                jumps::At::Closed { .. } => true,
            };
            match (back, across, edits) {
                (_, _, true) => trail.back_edited(&reachable),
                (true, false, _) => trail.back(&reachable),
                (false, false, _) => trail.forward(&reachable),
                (true, true, _) => trail.back_across(&ours, &reachable),
                (false, true, _) => trail.forward_across(&ours, &reachable),
            }
            .cloned()
        });
        let Some(place) = target.flatten() else {
            self.set_status(match (back, edits) {
                (_, true) => "no earlier edit",
                (true, _) => "no earlier place",
                (false, _) => "no later place",
            });
            return;
        };
        self.go_to_place(&place, w);
    }

    /// Whether this window is showing a view: one of its tabs, or one of the
    /// popups hanging off them.
    pub(super) fn shows_view(&self, view: TabId) -> bool {
        self.win().tabs.iter().any(|t| t.id == view)
            || self.win().popups.iter().any(|p| p.id == view)
    }

    /// Put the caret in a place off the trail. Whether the place is one this
    /// window can reach was settled by the walk that chose it — an entry it
    /// cannot is dropped there rather than stepped onto.
    pub(super) fn go_to_place(&mut self, place: &jumps::Place, w: &Workers) {
        // Going anywhere that is not inside the popup takes the popup down.
        // A popup is a look at something without leaving, and this *is*
        // leaving — and while one is up it holds the keyboard, so a caret
        // moved into a tab underneath it would be a caret nobody is typing
        // into: the next thing noted would be the popup's place again, in
        // front of the place we had just walked to, taking the way forward
        // with it.
        // A place inside one of them keeps that one, and takes down whatever
        // was opened *from* it: popups are a chain, the innermost holds the
        // keyboard, and landing in an outer one while an inner one is up is
        // the same caret nobody is typing into.
        let staying = match &place.at {
            jumps::At::Open { view, .. } => self.win().popups.iter().position(|p| p.id == *view),
            jumps::At::Closed { .. } => None,
        };
        let from = staying.map(|index| index + 1).unwrap_or(0);
        if from < self.win().popups.len() {
            self.close_popups_from(from, w);
        }
        match &place.at {
            jumps::At::Open { view, pos } => {
                // It is a *view*, so it may be a popup of this window rather
                // than a tab. Show whatever holds it before moving the caret,
                // or the caret would move somewhere nobody is looking — a
                // popup is on top already, and is now the innermost.
                if let Some(index) = self.win().tabs.iter().position(|t| t.id == *view) {
                    self.win_mut().active_tab = Some(index);
                }
                // The document may have shrunk under a trail that was mapped
                // through every edit; clamping is what keeps "mapped" from
                // meaning "trusted".
                let len = self
                    .views
                    .get(view)
                    .and_then(|v| self.docs.get(v.doc))
                    .map(|d| d.len_chars())
                    .unwrap_or(0);
                let Some(editor) = self.views.get_mut(view) else { return };
                // One caret, deliberately, and the third rule's exception
                // argued here: a *place* is somewhere you were, not an
                // arrangement of carets you were in. Keeping the ones that
                // were somewhere else would leave the next edit landing in
                // two places at once — one you went back to and one you did
                // not — and the press after it ambiguous about which of them
                // it is walking from. Every other way of arriving somewhere
                // does the same, for the same reason.
                editor.set_cursor((*pos).min(len), false);
                // Arriving, not walking: the place goes in the middle of the
                // view with what was around it, which is what makes going back
                // feel like returning to the work rather than to a line.
                editor.center_cursor = true;
                self.say_where(place);
            }
            // A file this window no longer holds open is still a place it was
            // working in: the way back to it is the way anything is opened,
            // which reuses the buffer if some other view has it and reads it
            // once if nobody does.
            jumps::At::Closed { path, line } => {
                self.apply(
                    Action::RevealLocation {
                        path: path.clone(),
                        line: *line,
                        col: 0,
                        utf16: false,
                        from: None,
                    },
                    w,
                );
                self.say_where(place);
            }
        }
    }

    /// Say where we landed. There is no list of places to look at — this is a
    /// feature used with one hand on a chord — so the status line is where the
    /// trail is legible: the file and the line, and whether it is somewhere
    /// you were working or somewhere you were reading.
    pub(super) fn say_where(&mut self, place: &jumps::Place) {
        let (name, line) = match &place.at {
            jumps::At::Open { view, pos } => {
                let doc = self.views.get(view).and_then(|v| self.docs.get(v.doc));
                (
                    doc.map(|d| d.title()).unwrap_or_default(),
                    doc.map(|d| d.line_of(*pos)).unwrap_or(0),
                )
            }
            jumps::At::Closed { path, line } => (
                path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                *line,
            ),
        };
        // The word only when it says something: everywhere on the trail was
        // somewhere you were, and which of them you *worked* in is the part
        // worth a word. A note on every one of them is noise on every one.
        let mark = if place.edited { " — edited here" } else { "" };
        self.set_status(format!("{name}:{}{mark}", line + 1));
    }

    /// Go to the next problem in this view's document, wrapping at the end.
    ///
    /// One view, not every view of the document: this is somebody reading their
    /// way through the complaints in the file in front of them, and the other
    /// views of it are other places somebody else is reading. The caret becomes
    /// the only one for the same reason — arriving somewhere is a place, and
    /// keeping the carets that were somewhere else would make the next press
    /// ambiguous about which of them is being cycled.
    ///
    /// A target inside a folded block needs nothing here: a caret that arrives
    /// somewhere hidden opens what hides it (`sync_folds`).
    pub(super) fn go_to_diagnostic(&mut self, view: TabId, severity: Option<document::Severity>, back: bool) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        let Some(doc) = self.docs.get(doc_id) else { return };
        let at = self.views.get(&view).map(|v| v.cursor()).unwrap_or(0);
        let Some(item) = doc.next_diagnostic(at.min(doc.len_chars()), severity, back) else {
            // Said plainly rather than passed over in silence: the counts on
            // the status line are clickable, and a click that does nothing has
            // to say why.
            let what = match severity {
                Some(document::Severity::Info) => "notice",
                Some(severity) => severity.label(),
                None => "problem",
            };
            self.set_status(format!("no {what} in this file"));
            return;
        };
        let pos = doc.char_of_lsp(item.line, item.start_u16);
        if let Some(v) = self.views.get_mut(&view) {
            v.set_cursor(pos, false);
            // Arriving, not walking — the same as a definition or a symbol out
            // of a list, so the problem is read with the code around it.
            v.center_cursor = true;
        }
        // The mark landed on says the rest: a "no problem" from before goes.
        self.set_status(String::new());
    }

    /// List what the servers complain about, worst first: in the files they
    /// were told of what is marked there, in the others what they last said.
    pub(super) fn show_problems(&mut self) {
        let mut found: Vec<(&Path, &document::Diagnostic, Option<&Path>)> = Vec::new();
        for doc in self.docs.values() {
            let (Some(path), Some(items)) = (doc.path.as_deref(), doc.diagnostics.get()) else { continue };
            let root = doc.servers.first().and_then(|(_, root)| root.as_deref());
            found.extend(items.iter().map(|item| (path, item, root)));
        }
        for (path, ((_, root), items)) in self.elsewhere.iter().flat_map(|(path, said)| said.iter().map(move |said| (path, said))) {
            if self.doc_by_path(path).and_then(|id| self.docs.get(id)).is_none_or(|doc| !doc.lsp_open()) {
                found.extend(items.iter().map(|item| (&**path, item, root.as_deref())));
            }
        }
        if found.is_empty() {
            self.set_status("no problems reported");
            return;
        }
        found.sort_by_key(|(path, item, _)| (item.severity, *path, item.line, item.start_u16));
        let palette = palette::Palette::problems(found.into_iter(), &self.folders());
        self.win_mut().palette = Some(palette);
    }

    /// Go to the next misspelling in this view's document, as
    /// [`AppState::go_to_diagnostic`] goes to a problem: one caret, centred.
    pub(super) fn go_to_misspelling(&mut self, view: TabId, back: bool) {
        let Some(doc) = self.doc_of(view) else { return };
        // From the far side of the word that is selected, so it is not found again.
        let (from, to) = self.views.get(&view).map(|v| v.primary().range()).unwrap_or((0, 0));
        let at = if back { from } else { to };
        let Some(item) = doc.next_misspelling(at.min(doc.len_chars()), back) else {
            self.set_status("no misspelling marked here");
            return;
        };
        let (start, end) = doc.correction_range(item);
        let message = match item.replacements.first() {
            Some(best) => format!("{} → {best}", item.text),
            None => item.message.clone(),
        };
        if let Some(v) = self.views.get_mut(&view) {
            // The word selected, so typing replaces it.
            v.set_carets(vec![Caret { anchor: start, cursor: end, goal_col: None, primary: true }]);
            v.center_cursor = true;
        }
        self.set_status(message);
    }

    /// Read this view's file again in `enc`, or write it in `enc` from now on.
    /// Reading again throws away what is not saved, so that is asked first.
    pub(super) fn set_encoding(&mut self, view: TabId, enc: encoding::Enc, reopen: bool, confirmed: bool, w: &Workers) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else { return };
        let Some(doc) = self.docs.get(doc_id).filter(|d| !d.read_only) else { return };
        let Some(path) = doc.path.clone() else {
            self.set_status("no file yet: an encoding is how a file is written");
            return;
        };
        if reopen && doc.edited() && !confirmed {
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.ask(dialog::Dialog {
                title: "Reopen with encoding".into(),
                paths: Vec::new(),
                message: format!("Reading {name} again as {} loses what is not saved.", enc.name()),
                buttons: vec![
                    dialog::Button::new("Reopen", Action::SetEncoding { view, encoding: enc, reopen, confirmed: true }),
                    dialog::Button::cancel("Cancel"),
                ],
                default: 1,
                cancel: 1,
            });
            return;
        }
        if let Some(doc) = self.docs.get_mut(doc_id) {
            doc.chosen.encoding = true;
        }
        match reopen {
            true => {
                let stored = encoding::stored(enc);
                if let Some(doc) = self.docs.get_mut(doc_id) {
                    doc.encoding = stored;
                }
                w.fs.revert_file(path, self.reads_binaries(), stored, None)
            }
            false => {
                self.write_in(doc_id, enc, w);
                self.save_view(view, w, false, false)
            }
        }
        self.set_status(format!("{} as {}", if reopen { "reopened" } else { "saved" }, enc.name()));
    }

    /// Ask git for what differs from its copy of this view's file.
    pub(super) fn ask_base_hunks(&mut self, view: TabId, at: Option<(usize, usize)>, w: &Workers) {
        let Some(doc) = self.doc_of(view).filter(|d| !d.read_only) else { return };
        let Some(path) = doc.path.clone() else {
            self.set_status("no file: git has nothing to compare it with");
            return;
        };
        crate::workers::git::base_hunks(&w.actions, view, at, doc.version, path, doc.encoding, doc.text.clone());
    }

    /// What a command about changes is about: the place pointed at, or what
    /// every caret of the view has.
    fn places_of(&self, view: TabId, at: Option<(usize, usize)>) -> Vec<(usize, usize)> {
        match at {
            Some(at) => vec![at],
            None => self.views.get(&view).map(|view| view.carets().iter().map(|caret| caret.range()).collect()).unwrap_or_default(),
        }
    }

    pub(super) fn stage_hunk(&mut self, view: TabId, at: Option<(usize, usize)>, w: &Workers) {
        let places = self.places_of(view, at);
        let Some(id) = self.views.get(&view).map(|view| view.doc) else { return };
        let Some(doc) = self.docs.get(id).filter(|doc| !doc.read_only) else { return };
        let Some(path) = doc.path.clone() else {
            return self.set_status("no file: git has nothing to compare it with");
        };
        crate::workers::git::stage_hunks(&w.actions, w.fs.quiet(), id, places, path, doc.encoding, doc.text.clone());
    }

    pub(super) fn hunks_staged(&mut self, doc: DocId, count: usize) {
        if let Some(doc) = self.docs.get_mut(doc) {
            doc.against.doubt();
        }
        if count > 0 {
            self.set_status(format!("staged {}", found::plural(count, "change", "changes")));
        }
    }

    pub(super) fn git_compared(&mut self, doc: DocId, path: &Path, version: u64, base: Option<std::sync::Arc<str>>, changed: Vec<diff::Changed>) {
        let Some(doc) = self.docs.get_mut(doc) else { return };
        doc.against.accept(base, (version, doc.version), changed);
        if doc.path.as_deref() != Some(path) {
            doc.against.doubt();
        }
    }

    /// Git may have something else than it had, of any file open.
    pub fn doubt_changes(&mut self) {
        self.docs.values_mut().for_each(|doc| doc.against.doubt());
    }

    /// Ask what differs from git in each document on screen that shows it, once
    /// it has been typed in or git is in doubt. Once a frame, bounded by the
    /// windows, and one question at a time for each.
    pub fn sync_changes(&mut self, w: &Workers) {
        let shown: Vec<DocId> = self
            .windows
            .iter()
            .flat_map(|win| win.fronts())
            .filter_map(|tab| self.views.get(&tab))
            .filter(|view| view.prefs.show_changes(self.settings_for(self.syntax_of(view.doc))))
            .map(|view| view.doc)
            .collect();
        for id in shown {
            let Some(doc) = self.docs.get_mut(id).filter(|doc| !doc.read_only && doc.text.len_bytes() <= COMPARED) else { continue };
            let Some(path) = doc.path.clone() else { continue };
            if let Some(base) = doc.against.ask(&path, doc.version) {
                crate::workers::git::compare(&w.actions, id, doc.version, base, path, doc.encoding, doc.text.clone());
            }
        }
    }

    /// Put back git's text for every hunk a caret of this view touches. An
    /// answer about text since edited is asked again rather than applied.
    pub(super) fn revert_hunks(
        &mut self,
        view: TabId,
        at: Option<(usize, usize)>,
        version: u64,
        hunks: Result<Vec<diff::Hunk>, String>,
        w: &Workers,
    ) {
        let Some(doc) = self.views.get(&view).map(|v| v.doc) else { return };
        if self.docs.get(doc).map(|d| d.version) != Some(version) {
            return match at {
                None => self.ask_base_hunks(view, None, w),
                // Pointed at, it is somewhere else by now.
                Some(_) => self.set_status("the text changed meanwhile: nothing was reverted"),
            };
        }
        let hunks = match hunks {
            Ok(hunks) => hunks,
            Err(error) => return self.set_status(error),
        };
        let mut runs: Vec<(usize, usize, String)> = Vec::new();
        for (from, to) in self.places_of(view, at) {
            for hunk in diff::touching(&hunks, from, to) {
                if !runs.iter().any(|(start, _, _)| *start == hunk.chars.start) {
                    runs.push((hunk.chars.start, hunk.chars.end, hunk.base.clone()));
                }
            }
        }
        match runs.is_empty() {
            true => self.set_status("no change here from what git has"),
            false => {
                let count = runs.len();
                self.replace_runs(doc, runs, w);
                self.set_status(format!("reverted {} to what git has", found::plural(count, "change", "changes")));
            }
        }
    }

    /// What the disk holds against a buffer, as a patch in a tab of its own:
    /// the same tab again for the same file, refilled.
    pub(super) fn show_disk_diff(&mut self, path: PathBuf, patch: Result<String, String>, w: &Workers) {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let patch = match patch {
            Ok(patch) if patch.is_empty() => {
                self.set_status(format!("{name} is as it is on disk"));
                return;
            }
            Ok(patch) => patch,
            Err(error) => {
                self.set_status(error);
                return;
            }
        };
        let title = format!("{name}: disk ↔ buffer");
        let of = self.doc_by_path(&path);
        let showing = self.docs.iter().find(|(_, d)| of.is_some() && d.disk_diff_of == of);
        let id = match showing.map(|(id, _)| id) {
            Some(id) => {
                self.refill(id, Rope::from_str(&patch));
                self.focus_doc(id);
                id
            }
            None => {
                let mut doc = Document::composed(title, Rope::from_str(&patch), Language::PlainText, Vec::new());
                doc.syntax_choice = Some(std::sync::Arc::from("Diff"));
                doc.disk_diff_of = of;
                let id = self.docs.insert(doc);
                self.open_doc_tab(id);
                id
            }
        };
        self.request_highlight(id, w);
    }

    /// Apply a jump once the target file actually has a tab.
    pub(super) fn resolve_pending_goto(&mut self) {
        for goto in std::mem::take(&mut self.pending_goto) {
            if !self.go_to(&goto) {
                self.pending_goto.push(goto);
            }
        }
    }

    /// Whether the file is here to go to a place in.
    fn go_to(&mut self, (path, line, col, utf16): &(PathBuf, usize, usize, bool)) -> bool {
        let (line, col) = (*line, *col);
        let Some(doc_id) = self.doc_by_path(path) else { return false };
        let Some(index) = self.tab_of_doc(doc_id) else { return false };
        self.win_mut().active_tab = Some(index);
        let Some(tab) = self.win().tabs.get(index).map(|t| t.id) else { return false };
        let pos = self.docs.get(doc_id).map(|d| {
            if *utf16 {
                d.char_of_lsp(line, col)
            } else {
                let (start, end) = d.line_range(line.min(d.len_lines().saturating_sub(1)));
                (start + col).min(end)
            }
        });
        if let (Some(pos), Some(view)) = (pos, self.views.get_mut(&tab)) {
            view.set_cursor(pos, false);
            // Arriving, not walking: a definition, a diagnostic, a symbol out
            // of a list. The line goes in the middle of the view with what is
            // around it on screen, rather than one row inside whichever edge it
            // happened to come in through.
            view.center_cursor = true;
        }
        true
    }

    /// Everything the carets are standing on, handed to the worker that can
    /// say what it is.
    ///
    /// Without a selection it is one name per caret, from the line that caret
    /// is in — bounded by the carets and the length of their lines, never by
    /// the document.
    ///
    /// A selection is a *list*: one name per line of it, so a block of paths
    /// pasted out of a build log, a `git status` or a search result opens as a
    /// block of tabs. Each of those lines is asked twice over — the whole line
    /// first, then only the part of it that was selected — because a selection
    /// that stops halfway through a name is the usual way of pointing at the
    /// line it is in, and a name is far more often the whole line than a piece
    /// of one. Which of the two is really there is the filesystem's answer and
    /// so is the worker's, in one go; nothing here touches the disk.
    ///
    /// A web address goes straight to the desktop: it is not a file and there
    /// is nothing to look for.
    pub(super) fn open_under_cursors(&mut self, view: TabId, w: &Workers) {
        use crate::state::paths;

        if self.results_doc(view).is_some() {
            self.open_found(view, w);
            return;
        }
        if self.doc_of(view).is_some_and(|d| d.outline.is_some()) {
            // The followed caret alone: they all lead into one file, which can
            // be shown at one place.
            let at = self.views.get(&view).map(|v| v.cursor()).unwrap_or(0);
            self.open_link_at(view, at, w);
            return;
        }

        let Some(doc) = self.doc_of(view) else { return };
        let Some(v) = self.views.get(&view) else { return };
        let len = doc.len_chars();
        // One group per name, each group the readings of it to try in order.
        let mut specs: Vec<Vec<paths::Spec>> = Vec::new();
        let mut urls: Vec<String> = Vec::new();
        let mut over = false;
        // What a selection may cost, in lines. A selection is the user's own
        // bound and is usually a handful of paths — but Ctrl+A is a selection
        // too, and every line of it would be a name to look for in every base
        // folder. So the walk stops here and says it did, rather than turning
        // one keystroke into a hundred thousand `metadata` calls.
        const LINES: usize = 200;
        for caret in v.carets() {
            let (from, to) = caret.range();
            let (from, to) = (from.min(len), to.min(len));
            // One name, in the readings to try for it. A web address is the
            // desktop's whichever reading found it and never goes to the
            // worker; a reading that repeats the one before it — a line
            // selected whole, where the part *is* the line — is one question,
            // and so is a name two carets are both standing on.
            let mut name = |readings: Vec<paths::Spec>| {
                let mut group: Vec<paths::Spec> = Vec::new();
                for spec in readings {
                    if paths::is_url(&spec.text) {
                        if !urls.contains(&spec.text) {
                            urls.push(spec.text);
                        }
                        continue;
                    }
                    if group.last() != Some(&spec) {
                        group.push(spec);
                    }
                }
                if !group.is_empty() && !specs.contains(&group) {
                    specs.push(group);
                }
            };
            if to > from {
                let first = doc.text.char_to_line(from);
                // `to` is exclusive: a selection that ends at the start of a
                // line has not taken anything from it.
                let last = doc.text.char_to_line(to.saturating_sub(1));
                if last - first + 1 > LINES {
                    over = true;
                }
                for line in first..=last.min(first + LINES.saturating_sub(1)) {
                    let (start, end) = doc.line_range(line);
                    let whole = doc.text.slice(start..end).to_string();
                    // The part of this line the selection actually covers,
                    // which on every line but the two ends is all of it.
                    let (a, b) = (from.max(start), to.min(end));
                    let part = doc.text.slice(a.min(b)..b).to_string();
                    // The line as one name first, then the run inside the
                    // part that was selected: the fallback the doc comment
                    // above argues for, and the order the worker tries them in.
                    let readings: Vec<paths::Spec> = [paths::whole(&whole), paths::spec_at(&part, 0)]
                        .into_iter()
                        .flatten()
                        .collect();
                    name(readings);
                }
            } else {
                let line = doc.text.char_to_line(from);
                // The line without its terminator, and where the caret is in
                // it: one line of text, whatever the document's length.
                let (start, end) = doc.line_range(line);
                let spec = paths::spec_at(
                    &doc.text.slice(start..end).to_string(),
                    from.saturating_sub(start),
                );
                if let Some(spec) = spec {
                    name(vec![spec]);
                }
            }
        }
        for url in urls {
            crate::workers::os::open_url(&w.actions, url);
        }
        // In a patch, every caret is somewhere in somebody's file, whatever the
        // text under it looks like.
        let places: Vec<Action> = v
            .carets()
            .iter()
            .filter_map(|caret| self.git_place_at(view, caret.cursor))
            .collect();
        if !places.is_empty() {
            for place in places {
                self.apply(place, w);
            }
            return;
        }
        if specs.is_empty() {
            self.set_status("nothing under the cursor to open");
            return;
        }
        if over {
            self.set_status(format!("opening the first {LINES} lines of the selection"));
        }
        for group in specs.iter_mut() {
            for spec in group.iter_mut() {
                self.git_plain_spec(view, spec);
            }
        }
        let bases = self.link_bases(view);
        w.fs.resolve(specs, bases, self.import_extensions(view));
    }

    /// Where a relative name could be, best first: beside the file it was
    /// written in, then each root the sidebar shows. A list
    /// of folders the user opened — never a walk of any of them.
    pub(super) fn link_bases(&self, view: TabId) -> Vec<PathBuf> {
        let mut bases: Vec<PathBuf> = Vec::new();
        let mut base = |path: Option<PathBuf>| {
            if let Some(path) = path
                && !bases.contains(&path) {
                    bases.push(path);
                }
        };
        base(
            self.doc_of(view)
                .and_then(|d| d.path.as_deref())
                .and_then(|p| p.parent())
                .map(|p| p.to_path_buf()),
        );
        // Git output has no file of its own, but everything written in it is
        // relative to the repository the command ran in: `status` lists
        // `src/state/mod.rs`, a patch says `b/src/state/mod.rs`. So the
        // repository is where its names are looked for, and a name in a status
        // or a log is a file you can open by pointing at it.
        base(
            self.doc_of(view)
                .and_then(|d| d.git.as_deref())
                .map(|run| run.root.clone()),
        );
        for root in self.folders() {
            base(Some(root));
        }
        base(crate::launch::folder().map(Path::to_path_buf));
        bases
    }

    /// Follow the link written across one character: a URL goes to the
    /// desktop, and a name goes to the worker to be found. What ctrl-clicking
    /// one does, and it is the same journey `alt+d` takes — the answer comes
    /// back as [`Action::PathsResolved`] and opens a tab, a folder in the tree
    /// or the file's own application.
    pub(super) fn open_link_at(&mut self, view: TabId, at: usize, w: &Workers) {
        // A patch answers for itself: the hunk says which file and the header
        // says which line, and neither is written in the text under the
        // pointer.
        if let Some(place) = self.git_place_at(view, at) {
            self.apply(place, w);
            return;
        }
        let Some(doc) = self.doc_of(view) else { return };
        match doc.link_at(at) {
            Some((_, _, crate::state::document::LinkTarget::Url(url))) => {
                crate::workers::os::open_url(&w.actions, url)
            }
            Some((_, _, crate::state::document::LinkTarget::Path(mut spec))) => {
                self.git_plain_spec(view, &mut spec);
                let bases = self.link_bases(view);
                w.fs.resolve(vec![vec![spec]], bases, self.import_extensions(view));
            }
            Some((_, _, crate::state::document::LinkTarget::Symbol(row))) => {
                let outline = doc.outline.as_deref();
                let symbol = outline.and_then(|o| o.symbols.get(row).cloned());
                let path = outline.and_then(|o| self.docs.get(o.source)).and_then(|d| d.path.clone());
                if let (Some(s), Some(path)) = (symbol, path) {
                    let place = Action::GotoSymbol {
                        path,
                        line: s.line,
                        character: s.character,
                        end_line: s.end_line,
                        end_character: s.end_character,
                        from: None,
                    };
                    self.apply(place, w);
                }
            }
            None => self.set_status("nothing under the pointer to open"),
        }
    }
}

impl AppState {
    pub(super) fn open_palette(&mut self, kind: crate::state::palette::Kind, w: &Workers) {
                self.list_asked = None;
                // The rows are built here, once, rather than on every frame
                // the palette is up.
                let palette = match kind {
                    // Opened on what it last ran, so a command used twice
                    // running is the chord and Enter.
                    palette::Kind::Command => {
                        palette::Palette::commands(self.win().last_command.as_ref())
                    }
                    // Listed off the UI thread, above.
                    palette::Kind::ColorScheme | palette::Kind::Font | palette::Kind::Servers(_) => return,
                    palette::Kind::WindowTitle => palette::Palette::window_titles(&self.settings().window_title),
                    // The definitions the highlight worker actually loaded,
                    // the user's own included: the enum knows twenty names and
                    // the set knows three hundred.
                    palette::Kind::Syntax => palette::Palette::syntax(
                        &self.syntax_names,
                        self.active_doc().and_then(|doc| doc.syntax_choice.as_deref()),
                    ),
                    palette::Kind::SyntaxPin(ref key) => palette::Palette::syntax_pin(
                        &self.syntax_names,
                        key,
                        self.settings().syntax_by_extension.get(key).map(String::as_str),
                    ),
                    palette::Kind::Folder => palette::Palette::folders(&self.folders),
                    palette::Kind::Line => palette::Palette::line(),
                    // The symbols are a server's answer, so this palette is
                    // opened by the reply and not by a chord — the chord asks
                    // the question. Opening it directly is opening it before
                    // there is anything in it, which is an empty list.
                    palette::Kind::Symbol => {
                        palette::Palette::symbols(std::path::PathBuf::new(), &[], (0, 0))
                    }
                    // A server's answer too, and opened by it for the same
                    // reason: there is nothing to list until one arrives.
                    palette::Kind::Locations => palette::Palette::locations(&[], &[], None),
                    palette::Kind::Problems => return self.show_problems(),
                    // The git kinds are the middle of an operation rather than
                    // a question anyone opens: `git_run` puts the field up with
                    // what it is waiting for, and the branch list is a worker's
                    // answer. Opening either from nothing is a field belonging
                    // to no operation, which can only sit there.
                    palette::Kind::GitText { op, paths } => {
                        palette::Palette::git_text(op, paths)
                    }
                    palette::Kind::GitBranch => palette::Palette::git_branches(
                        crate::git::Op::Status,
                        Vec::new(),
                        &[],
                    ),
                    // A server's answer as well, both of them: the list of
                    // what can be done here is one, and the rename field opens
                    // on what the server said the name is. The command asks
                    // the question; nothing opens these from nothing.
                    palette::Kind::Actions => palette::Palette::actions(
                        self.active_tab_id().unwrap_or(crate::state::tab::TabId(0)),
                        &[],
                    ),
                    palette::Kind::Rename { view, at } => {
                        palette::Palette::rename(view, at, String::new())
                    }
                    palette::Kind::Tools { .. } if self.settings().tools_here().next().is_none() => {
                        self.set_status("no tools yet: they are listed under tools in settings.json");
                        return;
                    }
                    palette::Kind::Tools { paths } => palette::Palette::tools(self.settings().tools_here(), paths),
                    palette::Kind::Encoding { view, reopen } => {
                        let current = self.doc_of(view).map_or(encoding::Enc::UTF_8, |d| d.written_in());
                        palette::Palette::encodings(view, reopen, current)
                    }
                    // Through `OpenAnything`, which knows what is typed.
                    palette::Kind::Anything { .. } => {
                        return self.apply(Action::OpenAnything(String::new()), w);
                    }
                    // Opened before any answer: the query is typed into it.
                    palette::Kind::ProjectSymbol { view, .. } => {
                        palette::Palette::project_symbols(view)
                    }
                };
                self.win_mut().palette = Some(palette);
                self.ask_project_symbols(false, w);
    }

    pub(super) fn close_palette(&mut self) {
                self.list_asked = None;
                // A palette that was showing you an answer rather than telling
                // you about one puts the scheme back to what the settings
                // name: dismissing it is saying no, and a no that left the
                // twentieth scheme walked past in force would be the palette
                // answering for you. Nothing was written, so the settings are
                // still the truth to go back to.
                let previewed = self
                    .win_mut()
                    .palette
                    .take()
                    .and_then(|palette| palette.preview)
                    .is_some();
                if previewed {
                    self.show_own_colors();
                }
    }

    /// Resolved once no palette is up: a command asks what is focused, and
    /// until then the answer is the palette.
    pub(super) fn run_command(&mut self, command: &crate::keymap::Command, target: &Target, w: &Workers) {
        if let Some(action) = command.to_action_for(self, target) {
            self.apply(action, w);
        }
    }

    pub(super) fn accept_palette(&mut self, row: Option<usize>, w: &Workers) {
                if let (Some(row), Some(palette)) = (row, self.win_mut().palette.as_mut()) {
                    palette.selected = row;
                }
                // Taken down *before* the answer runs: an answer that puts
                // another palette up (an operation asking for a message, a
                // rename field) would otherwise be taken down by the close.
                // Nothing typed yet leaves it up rather than closing on a
                // half-typed line number.
                if let Some(answer) = self.win().palette.as_ref().and_then(|p| p.answer()) {
                    // Only what was picked from the list of commands: what one
                    // of them asks next is answered in a palette of its own.
                    let is_picked = self.win().palette.as_ref().is_some_and(|p| matches!(p.kind, palette::Kind::Command));
                    self.apply(Action::ClosePalette, w);
                    if let Action::RunCommand(command) = &answer
                        && is_picked
                    {
                        self.win_mut().last_command = Some(command.clone());
                        // About what is picked in the sidebar, if that is where
                        // the user was: nothing else says which was meant.
                        let target = match self.tree_has_keyboard() && self.tree().first_selected().is_some() {
                            true => Target::Selection,
                            false => Target::None,
                        };
                        return self.run_command(command, &target, w);
                    }
                    self.apply(answer, w);
                }
    }

    pub(super) fn move_palette_selection(&mut self, by: isize) {
                if let Some(palette) = self.win_mut().palette.as_mut() {
                    let count = palette.matches().len();
                    if count == 0 {
                        palette.selected = 0;
                    } else {
                        // Wrapping, because a list you can walk off the end of
                        // is a list you have to look at to use.
                        let count = count as isize;
                        let at = palette.selected.min(count as usize - 1) as isize;
                        palette.selected = (at + by).rem_euclid(count) as usize;
                    }
                }
    }

    pub(super) fn word_located(&mut self, request: u64, path: PathBuf, at: Option<(usize, usize)>, w: &Workers) {
                let Some(chase) = self.chases.remove(&request) else {
                    return;
                };
                match at {
                    Some((line, character)) => self.chase_ends(chase, path, line, character, w),
                    // The declaration does not mention the word after all, so
                    // it came from somewhere else in the project — which is
                    // the other question.
                    None => self.chase_by_name(chase, w),
                }
    }

    /// The comment an answer was waiting for, or that it has none.
    pub(super) fn comment_found(&mut self, request: u64, comment: Option<String>, w: &Workers) {
        if let Some(mut ask) = self.asks.remove(&request)
            && let Some(markdown) = ask.hovered.take()
        {
            self.open_hover(ask, markdown, comment.as_deref(), w);
        }
    }

    pub(super) fn paths_resolved(&mut self, found: Vec<action::Resolved>, missed: Vec<String>, w: &Workers) {
                // Say what did not resolve rather than letting a typo look
                // like the key did nothing — and say it first, so that a
                // status the opening below sets is the one left standing.
                self.set_status(match (found.is_empty(), missed.is_empty()) {
                    (true, true) => "nothing under the cursor to open".to_string(),
                    (_, false) => format!("no such file: {}", missed.join(", ")),
                    _ => String::new(),
                });
                for item in found {
                    // A folder is not a tab: showing it means showing what is
                    // in it, which is the tree. A file with a place named in
                    // it opens at that place; without one it simply opens.
                    if item.dir {
                        self.apply(Action::RevealInTree(item.path), w);
                    } else if let Some(line) = item.line {
                        self.apply(
                            Action::RevealLocation {
                                path: item.path,
                                line: line.saturating_sub(1),
                                col: item.col.unwrap_or(1).saturating_sub(1),
                                utf16: false,
                                from: None,
                            },
                            w,
                        );
                    } else {
                        self.open_path(item.path, w);
                    }
                }
    }

    /// A symbol out of the list: go there, then mark the name that was
    /// landed on. The jump is `RevealLocation` — the one way a place in
    /// a file is reached — and the mark is what is left behind once the
    /// list has gone, so the answer to "where is it" is still on screen
    /// when the thing that asked has closed.
    pub(super) fn goto_symbol(&mut self, path: PathBuf, span: crate::workers::lsp::Span, from: Option<PathBuf>, w: &Workers) {
                let crate::workers::lsp::Span { line, character, end_line, end_character } = span;
                self.apply(
                    Action::RevealLocation {
                        path: path.clone(),
                        line,
                        col: character,
                        utf16: true,
                        // A symbol out of the list came from the server the
                        // list was asked of, and the file it is in belongs to
                        // that server — the same as a definition.
                        from: from.clone(),
                    },
                    w,
                );
                // Open by this name or not yet: then there is nothing to mark.
                let found = self
                    .doc_by_path(&path)
                    .and_then(|doc| Some((doc, self.tab_of_doc(doc)?)))
                    .and_then(|(doc, index)| Some((doc, self.win().tabs.get(index)?.id)));
                if let Some((doc, view)) = found
                    && let Some(document) = self.docs.get(doc) {
                        let start = document.char_of_lsp(line, character);
                        let end = document.char_of_lsp(end_line, end_character).max(start);
                        let version = document.version;
                        self.win_mut().marked_symbol = Some(crate::state::popup::SymbolMark {
                            view,
                            start,
                            end,
                            version,
                        });
                    }
    }

    pub(super) fn reveal_location(&mut self, path: PathBuf, line: usize, col: usize, utf16: bool, from: Option<PathBuf>, w: &Workers) {
                // Before the open, because a file already read is announced
                // inside it and the announcement is what this is for. One
                // announced already stays where it is.
                let told = self.doc_by_path(&path).and_then(|id| self.docs.get(id)).is_some_and(|doc| doc.lsp_open());
                if let Some(root) = from.filter(|_| !told) {
                    self.senders.insert(path.clone(), root);
                }
                self.pending_goto = vec![(path.clone(), line, col, utf16)];
                self.open_path(path, w);
                self.resolve_pending_goto();
    }

    pub(super) fn switch_companion(&mut self, view: TabId, w: &Workers) {
                let Some(path) = self.doc_of(view).and_then(|d| d.path.clone()) else {
                    self.set_status("no file: nothing goes with it");
                    return;
                };
                let candidates = paths::companions(&path);
                match candidates.is_empty() {
                    true => self.set_status("no companion file for this kind of file"),
                    false => w.fs.companion(path, candidates),
                }
    }

    pub(super) fn goto_line(&mut self, tab: TabId, line: usize) {
                let pos = self.doc_of(tab)
                    .map(|d| d.line_range(line).0);
                if let (Some(pos), Some(view)) = (pos, self.views.get_mut(&tab)) {
                    view.set_cursor(pos, false);
                    // Arriving somewhere, rather than walking there: the line
                    // asked for goes in the middle of the view, so what is
                    // around it is on screen with it. Only where there is room
                    // — the top and the bottom of a file cannot be centred, and
                    // the clamp in `ScrollTo` sees to that.
                    view.center_cursor = true;
                }
    }
}
