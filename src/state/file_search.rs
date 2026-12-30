//! The search that is about one file: the row under the tab bar.

use super::*;

/// What the primary caret has selected, as a question that finds it: a selection
/// spanning lines is not one anybody typed.
pub(super) fn selected_words(editor: &EditorView, doc: &Document, how: needle::Matching) -> Option<String> {
    let (start, end) = editor.primary().range();
    let selected = (end > start && end <= doc.len_chars()).then(|| doc.text.slice(start..end))?;
    (!selected.chars().any(|c| matches!(c, '\n' | '\r'))).then(|| match how.regex {
        true => needle::escaped(&selected.to_string()),
        false => selected.to_string(),
    })
}

fn origin_of(editor: &EditorView) -> shelf::Origin {
    shelf::Origin {
        carets: editor.carets().to_vec(),
        scroll_y: editor.scroll_y,
        scroll_row: editor.scroll_row,
        scroll_x: editor.scroll_x,
    }
}

/// The longest text, in characters, looked through without leaving the frame.
const AT_ONCE: usize = 4 << 20;

/// Where the carets go once what was looked for is found.
#[derive(Clone, Debug)]
pub enum Landing {
    /// The carets of the next, or every, occurrence, and whether whole words are taken.
    Gather(Vec<Caret>, bool),
    Step(Vec<Caret>),
    /// One place, in the middle of the view.
    Center(usize, usize),
}

/// Each caret on its next match, or the one before it. From `known`, every match
/// there is, when that is in hand; otherwise several carets share one walk, and
/// one costs the distance to its match.
fn stepped(text: &Rope, carets: &[Caret], search: &needle::Search, known: Option<&[(usize, usize)]>, forward: bool) -> Result<Vec<Caret>, String> {
    let every: Option<std::borrow::Cow<[(usize, usize)]>> = match known {
        Some(known) => Some(known.into()),
        None if carets.len() > 1 => Some(search.every(text, usize::MAX, &|| true).into()),
        None => None,
    };
    let step = |caret: &Caret| {
        let from = needle::step_from(caret, text.len_chars(), forward, search.pattern.is_of_places());
        let (anchor, cursor) = match (&every, forward) {
            (Some(every), _) => needle::step_among(every, from, forward),
            (None, true) => search.next(text, from, &|| true),
            (None, false) => search.previous(text, from),
        }?;
        Some(Caret { anchor, cursor, goal_col: None, primary: caret.primary })
    };
    carets.iter().map(|caret| step(caret).ok_or_else(|| "no match".to_string())).collect()
}

impl AppState {
    /// Put the find-and-replace row over this view.
    ///
    /// Over the *view*, not over a tab of answers: what this search finds is
    /// the text itself, banded where it is, so there is nothing to put in a
    /// document and nothing to open. The row that is already there is not
    /// replaced — the caret goes back into its field, which is what the chord
    /// means when it is pressed twice, and a row asking about a *tree* keeps
    /// asking: it has a walk behind it and a tab of hits under it, and neither
    /// of those is something Ctrl+F should throw away.
    ///
    /// `pick` is whether what is selected may become the question of a row that
    /// is up already. Not from its own fields, where the question is.
    pub(super) fn find_in_file(&mut self, view: TabId, pick: bool) {
        if self.shelves.contains_key(&view) {
            if pick {
                self.ask_for_selection(view);
            }
            if let Some(field) = self.shelves.get_mut(&view).and_then(|s| s.field.as_mut()) {
                field.grab = true;
            }
            return;
        }
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return;
        };
        // What is selected is what is being looked for, nearly always — and
        // when nothing is, the last thing that was, so the row comes up asking
        // the question it was last asked.
        let query = selected_words(editor, doc, self.buffer_how).or_else(|| self.searches.first().cloned()).unwrap_or_default();
        let buffer = shelf::Buffer {
            how: self.buffer_how,
            preserve: self.preserve_case,
            // Where the reader is, before a keystroke in the field moves them.
            origin: Some(origin_of(editor)),
            seeking: false,
            waiting: None,
            within: None,
            asked: None,
            replaced: false,
        };
        let row = self.buffer_row(&buffer, query, String::new(), true, None);
        self.shelves.insert(view, row);
        // The row comes up already showing what it is about: a query carried
        // over from the selection has an answer, and waiting for a keystroke to
        // show it would be the row asking a question it can already answer.
        self.seek(view);
    }

    /// The row is up and something else has been selected since: that is the
    /// question now. A match of the question already there is not something
    /// else — it is where the search itself put the caret.
    fn ask_for_selection(&mut self, view: TabId) {
        let Some(editor) = self.views.get(&view) else { return };
        let Some(doc) = self.docs.get(editor.doc) else { return };
        let Some(how) = self.shelves.get(&view).and_then(|shelf| shelf.buffer()).map(|buffer| buffer.how) else { return };
        let Some(query) = selected_words(editor, doc, how) else { return };
        let (start, end) = editor.primary().range();
        let origin = origin_of(editor);
        let found = self.is_match(view, (start, end));
        let Some(shelf) = self.shelves.get_mut(&view) else { return };
        let shelf::Kind::Buffer(buffer) = &mut shelf.kind else { return };
        if found {
            return;
        }
        buffer.origin = Some(origin);
        if let Some(field) = shelf.field.as_mut() {
            field.text = query;
        }
        shelf.history = None;
        self.seek(view);
    }

    /// Whether these characters are a match of the row's question.
    fn is_match(&mut self, view: TabId, at: (usize, usize)) -> bool {
        if let Some(found) = self.find_matches(view).filter(|found| !found.truncated) {
            return found.at.binary_search(&at).is_ok();
        }
        let Some(text) = self.doc_of(view).map(|doc| doc.text.clone()) else { return false };
        self.buffer_search(view)
            .is_some_and(|search| search.replacements_at(&text, &[at], &search.pattern.replacement("", false)) != [None])
    }

    /// Search what is selected and nothing else, or the whole file again.
    ///
    /// What every caret has selected, unless that is a match, which is where
    /// the search put it: then what was selected when the row went up.
    pub(super) fn toggle_in_selection(&mut self, view: TabId) {
        let Some(buffer) = self.shelves.get(&view).and_then(|shelf| shelf.buffer()) else { return };
        let turned_on = buffer.within.is_none();
        let mut places = Vec::new();
        let mut origin = buffer.origin.clone();
        if turned_on {
            let now = self.views.get(&view).map(origin_of);
            for from in [now, origin.clone()].into_iter().flatten() {
                places = from.carets.iter().map(Caret::range).filter(|(start, end)| end > start).collect();
                places.retain(|&at| !self.is_match(view, at));
                if !places.is_empty() {
                    origin = Some(from);
                    break;
                }
            }
            // What was selected is still the question the row came up with.
            if places.is_empty() && let Some(origin) = &origin {
                places = origin.carets.iter().map(Caret::range).filter(|(start, end)| end > start).collect();
            }
            if places.is_empty() {
                self.set_status("nothing is selected to search in");
                return;
            }
        }
        let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) else { return };
        buffer.within = turned_on.then(|| places.into());
        buffer.origin = origin;
        self.rebuild_shelf_row(view);
        self.seek(view);
    }

    /// What the find-in-this-file row says and offers.
    ///
    /// One place, for the reason [`AppState::find_shelf`] is one: a row built
    /// in two places is a row that can say two different things about one
    /// state. No count on it — a number that changes as the query is typed,
    /// beside the field being typed in, is a number in the wrong place, so it
    /// goes to the status line with every other count in the editor.
    pub(super) fn buffer_row(
        &self,
        buffer: &shelf::Buffer,
        query: String,
        replacement: String,
        grab: bool,
        history: Option<(usize, String)>,
    ) -> shelf::Shelf {
        // How a match is decided, then how to walk them, then the two that
        // rewrite the file — on the replacement's own row, and never the
        // answer the keyboard starts on: the row goes up over what somebody
        // was reading (the tenth rule).
        let mut buttons = vec![
            shelf::Button::new("Aa", Command::ShelfCase)
                .check(buffer.how.case)
                .hinted("match capitals"),
            shelf::Button::new("Word", Command::ShelfWholeWord)
                .check(buffer.how.whole_word)
                .hinted("only where the query is a whole word"),
            shelf::Button::new("Regexp", Command::ShelfRegex)
                .check(buffer.how.regex)
                .hinted("the query is a regular expression; $1 in the replacement is its first group, \\n a line break, \\U and \\L capitals or none up to \\E, \\u and \\l for one letter"),
        ];
        buttons.extend(shelf::Choice::OF_A_MATCH.map(|choice| choice_box(choice, chosen(choice, &buffer.how, None))));
        buttons.extend([
            shelf::Button::new("Selection", Command::ShelfInSelection)
                .check(buffer.within.is_some())
                .hinted("only in what is selected"),
            shelf::Button::new("Keep case", Command::ShelfPreserveCase)
                .check(buffer.preserve)
                .hinted("a replacement wears the capitals of what it replaces")
                .replacing(),
            shelf::Button::new("Previous", Command::FindPrevious).hinted("the match before the caret"),
            shelf::Button::new("Next", Command::FindNext).hinted("or press Enter"),
            shelf::Button::new("Replace", Command::ReplaceNext)
                .hinted("rewrite this one and go on")
                .replacing(),
            shelf::Button::new("Replace All", Command::ReplaceAll)
                .hinted("rewrite every match")
                .replacing(),
        ]);
        shelf::Shelf {
            kind: shelf::Kind::Buffer(buffer.clone()),
            field: Some(shelf::Field {
                text: query,
                hint: "Find…".into(),
                grab,
            }),
            replace: Some(shelf::Field {
                text: replacement,
                hint: "Replace with…".into(),
                // Never this one: the caret starts in the question.
                grab: false,
            }),
            // Only what is not already plain: a row over a file searches it.
            message: if buffer.within.is_some() { "in the selection" } else { "" }.into(),
            buttons,
            busy: false,
            history,
        }
    }

    /// Say a row again from what its shelf now holds, whichever of the three it
    /// is. What every command aimed at a row calls once it has changed
    /// something on it.
    pub(super) fn rebuild_shelf_row(&mut self, view: TabId) {
        match self.shelves.get(&view).map(|s| &s.kind) {
            Some(shelf::Kind::Files(_)) => self.rebuild_files_shelf(view, false),
            Some(shelf::Kind::Find(_)) => self.rebuild_find_shelf(view, false),
            Some(shelf::Kind::Buffer(_)) => {
                let Some(shelf) = self.shelves.get(&view) else {
                    return;
                };
                let Some(buffer) = shelf.buffer().cloned() else {
                    return;
                };
                let query = shelf.query().to_string();
                let replacement = shelf.replacement().to_string();
                let grab = shelf.field.as_ref().is_some_and(|f| f.grab);
                let history = shelf.history.clone();
                let row = self.buffer_row(&buffer, query, replacement, grab, history);
                self.shelves.insert(view, row);
            }
            // A row reporting a job says what the job said; there is nothing
            // on it that a command changes.
            Some(shelf::Kind::Job { .. }) | None => {}
        }
    }

    /// What the row over this view is asking — `None` when there is no row,
    /// or nothing typed in it.
    pub(super) fn buffer_query(&self, view: TabId) -> Option<needle::Query> {
        let shelf = self.shelves.get(&view)?;
        let buffer = shelf.buffer()?;
        (!shelf.query().is_empty()).then(|| buffer.query(shelf.query()))
    }

    /// The same, as a matcher. A pattern that does not compile is said on the
    /// status line, once, here, and then there is nothing to look for.
    pub(super) fn buffer_search(&mut self, view: TabId) -> Option<needle::Search> {
        let query = self.buffer_query(view)?;
        match query.search(&self.settings_in(view).word_separators) {
            Ok(search) => Some(search),
            Err(err) => {
                self.set_status(format!("not a pattern: {err}"));
                None
            }
        }
    }

    /// Put the reader back where the row went up over them: every caret, and
    /// the scroll. The third rule — a search started with five carets in the
    /// text puts five carets back.
    pub(super) fn restore(&mut self, view: TabId, origin: shelf::Origin) {
        let Some(editor) = self.views.get_mut(&view) else {
            return;
        };
        if !origin.carets.is_empty() {
            editor.set_carets(origin.carets);
        }
        editor.scroll_y = origin.scroll_y;
        editor.scroll_row = origin.scroll_row;
        editor.scroll_x = origin.scroll_x;
        // The scroll above *is* where the reader was, so the view must not
        // then chase a caret back onto the screen and undo it.
        editor.follow_cursor = false;
    }

    /// The offsets into `doc` held outside its views, moved with its text: the
    /// place each find row goes back to, the places it searches, the word a popup
    /// hangs from, and the colour a wheel is over.
    /// `edited` is the view somebody typed in: that takes its search up, since
    /// Escape must not leave what was just typed.
    pub(super) fn origins_follow(&mut self, edited: Option<TabId>, doc: DocId, map: impl Fn(usize) -> usize) {
        for pick in self.windows.iter_mut().filter_map(|win| win.picker.as_mut()) {
            if let PickTarget::Text { doc: over, start, end, .. } = &mut pick.target
                && *over == doc
            {
                // Text arriving right before the colour pushes it along.
                *start = map(*start).max(map(*start + 1).saturating_sub(1));
                *end = map(*end).max(*start);
            }
        }
        for popup in self.windows.iter_mut().flat_map(|win| win.popups.iter_mut()) {
            if self.views.get(&popup.origin).is_some_and(|view| view.doc == doc) {
                popup.anchor = map(popup.anchor);
            }
        }
        for (view, shelf) in self.shelves.iter_mut() {
            let shelf::Kind::Buffer(buffer) = &mut shelf.kind else { continue };
            if self.views.get(view).is_none_or(|v| v.doc != doc) {
                continue;
            }
            if let Some(within) = &mut buffer.within {
                *within = within.iter().map(|&(start, end)| (map(start), map(end))).collect();
            }
            if Some(*view) == edited {
                buffer.origin = None;
                buffer.seeking = false;
            } else if let Some(origin) = &mut buffer.origin {
                for caret in &mut origin.carets {
                    caret.cursor = map(caret.cursor);
                    caret.anchor = map(caret.anchor);
                }
            }
        }
    }

    /// The search has been taken up on purpose — Enter, Next, a replacement —
    /// so there is no longer a place to be put back to, and the query is worth
    /// remembering.
    ///
    /// Typing in the field is not this: what a keystroke does is a look, and a
    /// look is what Escape takes back.
    pub(super) fn accept_find(&mut self, view: TabId) {
        let query = self.shelves.get(&view).map(|s| s.query().to_string());
        if let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            buffer.origin = None;
            // The look still out is superseded: its answer would move the
            // carets back from where this put them.
            buffer.seeking = false;
        }
        if let Some(query) = query.filter(|q| !q.is_empty()) {
            self.remember_search(query);
        }
    }

    /// One more question asked, at the front of the list and only once.
    ///
    /// Bounded by [`MAX_SEARCHES`], which is what keeps a list somebody walks
    /// with one key a list and not a log. Asking the same thing again moves it
    /// to the front rather than adding a second copy: Up is for getting back to
    /// what you typed, and a history that repeats itself makes that further
    /// away rather than nearer.
    pub(super) fn remember_search(&mut self, query: String) {
        self.searches.retain(|old| *old != query);
        self.searches.insert(0, query);
        self.searches.truncate(MAX_SEARCHES);
    }

    /// Move to the first match from where the reader was — the search that
    /// happens as the query is typed.
    ///
    /// From the *origin* and not from the caret, which is what makes typing
    /// feel like one search growing narrower rather than a series of jumps
    /// forward: `fo` and `foo` are answered by the same place, and a letter
    /// deleted goes back to where a letter typed came from. Once the search
    /// has been accepted there is no origin left and the caret is where the
    /// looking starts, which is the same rule read the other way.
    ///
    /// Asked of the find worker with the list of every match (`seek_from`),
    /// since a query that matches nothing is a walk of the whole file; the
    /// answer arrives as `Action::Sought`.
    pub(super) fn seek(&mut self, view: TabId) {
        let Some(buffer) = self.shelves.get(&view).and_then(|shelf| shelf.buffer()) else {
            return;
        };
        let origin = buffer.origin.clone();
        // Nothing to look for — the row is empty again, or holds a pattern
        // half typed — so the reader goes back to where they were rather than
        // being left at the last thing a half-typed query happened to match.
        let looking = self.buffer_search(view).is_some();
        if let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            buffer.seeking = looking;
            buffer.waiting = None;
            buffer.replaced = false;
        }
        if !looking && let Some(origin) = origin {
            self.restore(view, origin);
        }
    }

    /// Where a look still waiting for its first match starts: the origin's
    /// primary caret, or the view's once the search has been accepted.
    pub(super) fn seek_from(&self, view: TabId) -> Option<usize> {
        let buffer = self.shelves.get(&view)?.buffer()?;
        if !buffer.seeking {
            return None;
        }
        if buffer.waiting == Some(shelf::Waiting::Step { forward: true }) {
            let is_of_places = buffer.how.regex && needle::is_of_places(self.shelves.get(&view)?.query());
            let len = self.doc_of(view)?.len_chars();
            return self.views.get(&view).map(|editor| needle::step_from(&editor.primary(), len, true, is_of_places));
        }
        let from = buffer
            .origin
            .as_ref()
            .and_then(|origin| origin.carets.iter().find(|c| c.primary))
            .map(|caret| caret.range().0);
        Some(from.unwrap_or_else(|| {
            self.views.get(&view).map_or(0, |editor| editor.primary().range().0)
        }))
    }

    /// The worker's answer to a look: gone to, if it is about the text on
    /// screen, the question in the box and the place the look starts from, and
    /// the look is still wanted.
    pub(super) fn sought(&mut self, view: TabId, version: u64, query: needle::Query, from: usize, hit: Option<(usize, usize)>) {
        let current = self
            .views
            .get(&view)
            .and_then(|editor| self.docs.get(editor.doc))
            .is_some_and(|doc| doc.version == version);
        if !current || self.buffer_query(view) != Some(query) || self.seek_from(view) != Some(from) {
            return;
        }
        if let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            buffer.seeking = false;
            buffer.waiting = None;
            // The list goes on without it, so another look has to be asked for.
            if let Some(asked) = &mut buffer.asked {
                asked.from = None;
            }
        }
        match hit {
            Some((start, end)) => {
                self.select_match(view, start, end);
                self.report_matches(view);
            }
            // Said, and nothing moved: a query with a typo in it leaves the
            // reader looking at where they were rather than at the last place
            // its first three letters matched.
            None => self.set_status("no match"),
        }
    }

    /// Select a match and take the view to it.
    ///
    /// One caret, deliberately, and it is the one place in the editor that
    /// collapses them: a search says *this place*, and answering it with the
    /// old carets still standing would leave a selection over there and the
    /// screen over here. The carets that were there are not lost — they are in
    /// the row's origin, and Escape puts every one of them back.
    pub(super) fn select_match(&mut self, view: TabId, at: usize, end: usize) {
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return;
        };
        // Whether the hit is already on screen decides how it is arrived at:
        // stepping through the matches on this screenful should not jump the
        // page about, and a hit a thousand lines away should land in the middle
        // with its neighbours around it.
        let line = doc.text.char_to_line(at.min(doc.len_chars()));
        let row = editor.folds.to_visible(line) as f64;
        let showing = row >= editor.scroll_y && row < editor.scroll_y + editor.rows as f64;
        let Some(editor) = self.views.get_mut(&view) else {
            return;
        };
        editor.set_carets(vec![Caret {
            anchor: at,
            cursor: end,
            goal_col: None,
            primary: true,
        }]);
        editor.follow_cursor = true;
        editor.center_cursor = !showing;
    }

    /// Whether this has to wait for the worker, which is then asked, and does it
    /// when it answers. One caret going on is a look from its end, which is
    /// answered before the list.
    fn waits_for_matches(&mut self, view: TabId, search: &needle::Search, waiting: shelf::Waiting, w: &Workers) -> bool {
        let is_quick = !matches!(search.pattern, needle::Pattern::Regex { .. }) && self.doc_of(view).is_none_or(|doc| doc.len_chars() <= AT_ONCE);
        if is_quick || self.find_matches(view).is_some() {
            return false;
        }
        let is_look = waiting == shelf::Waiting::Step { forward: true }
            && self.views.get(&view).is_some_and(|editor| editor.carets().len() == 1);
        if is_look {
            self.accept_find(view);
        }
        let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) else {
            return false;
        };
        buffer.seeking = is_look;
        buffer.waiting = Some(waiting);
        self.request_matches(view, w);
        true
    }

    /// The next match after the carets, or the one before them.
    ///
    /// What is looked for is the row's query when there is a row, and what is
    /// under the caret when there is not — which is the whole of "find what I
    /// am pointing at, without opening anything": no row, no field, no mode,
    /// just the word and a chord.
    ///
    /// Every caret moves, not the primary one: the third rule. Five carets in
    /// five calls to one function all step to their own next occurrence, and
    /// the primary stays the primary so the view still follows one place.
    pub(super) fn find_step(&mut self, view: TabId, forward: bool, w: &Workers) {
        let separators = self.settings_in(view).word_separators.clone();
        let asked = self.buffer_query(view).is_some();
        let from_row = match asked {
            true => self.buffer_search(view),
            false => None,
        };
        // A row asking a pattern that does not compile has said so; nothing moves.
        if asked && from_row.is_none() {
            return;
        }
        let Some(search) = from_row else {
            return self.find_carets(view, w, move |text, editor| {
                // What the caret is on: the selection when there is one, and
                // the word it is standing in when there is not. Capitals count
                // and a word matches whole words — both read off the text
                // rather than held as a mode, exactly as `occurrences` does it,
                // so the gesture says what it is pointing at and nothing else.
                let primary = editor.primary();
                let (start, end) = match primary.has_selection() {
                    true => primary.range(),
                    false => word_at(text, primary.cursor.min(text.len_chars()), &separators),
                };
                if end <= start {
                    return None;
                }
                let whole_word = word_bounded(text, start, end, &separators)
                    && text.slice(start..end).chars().all(|c| is_word_char(c, &separators));
                let needle = Needle::of(text, start, end, true, whole_word, &separators);
                let search = needle::Search::everywhere(needle::Pattern::Plain(needle));
                Some(stepped(text, editor.carets(), &search, None, forward).map(Landing::Step))
            });
        };
        if self.waits_for_matches(view, &search, shelf::Waiting::Step { forward }, w) {
            return;
        }
        let (Some(editor), Some(doc)) = (self.views.get(&view), self.doc_of(view)) else {
            return;
        };
        // Per caret, each from its own end of its own selection: forwards is
        // "past what is selected", backwards is "before it", which is what
        // makes pressing one and then the other come back to where it started.
        //
        // From the worker's list when it is all there; otherwise several
        // carets share one walk, and one costs the distance to its match.
        let known = self.find_matches(view).filter(|found| !found.truncated).map(|found| found.at.as_slice());
        let found = stepped(&doc.text, editor.carets(), &search, known, forward).map(Landing::Step);
        self.land(view, found, w);
    }

    /// Look through a view's text for where its carets go: here, or by a thread
    /// where the text is too big for a frame. `None` is nothing to look for.
    fn find_carets(&mut self, view: TabId, w: &Workers, find: impl FnOnce(&Rope, &EditorView) -> Option<Result<Landing, String>> + Send + 'static) {
        let Some(editor) = self.views.get(&view) else { return };
        let Some(doc) = self.docs.get(editor.doc) else { return };
        if doc.len_chars() <= AT_ONCE {
            if let Some(found) = find(&doc.text, editor) {
                self.land(view, found, w);
            }
            return;
        }
        let (text, editor, version, actions) = (doc.text.clone(), editor.clone(), doc.version, w.actions.clone());
        crate::workers::start("file-search", move || {
            let _task = progress::Work::new("Finding text").start(&actions);
            if let Some(found) = find(&text, &editor) {
                let _ = actions.send(Action::CaretsFound { view, version, was: editor.carets().to_vec(), found });
            }
        });
    }

    /// Nothing, when the text or the carets are others by now.
    pub(super) fn carets_found(&mut self, view: TabId, version: u64, was: &[Caret], found: Result<Landing, String>, w: &Workers) {
        let is_same = self.views.get(&view).is_some_and(|editor| editor.carets() == was);
        if is_same && self.doc_of(view).is_some_and(|doc| doc.version == version) {
            self.land(view, found, w);
        }
    }

    pub(super) fn select_occurrence(&mut self, view: TabId, mode: Occurrence, w: &Workers) {
        let separators = self.settings_in(view).word_separators.clone();
        self.find_carets(view, w, move |text, editor| {
            occurrences(text, editor, mode, &separators).map(|(carets, whole_word)| Ok(Landing::Gather(carets, whole_word)))
        });
    }

    /// Select the next place `text` is written after the caret the view follows,
    /// wrapping, whatever its case: it is one place to go to and look at.
    pub(super) fn find_in_view(&mut self, view: TabId, text: &str, w: &Workers) {
        let separators = self.settings_in(view).word_separators.clone();
        let wanted = text.to_string();
        self.find_carets(view, w, move |text, editor| {
            let needle = needle::Needle::new(&wanted, false, false, &separators);
            let start = needle.next(text, editor.cursor());
            Some(start.map(|start| Landing::Center(start, start + needle.width())).ok_or_else(|| format!("not in this file: {wanted}")))
        });
    }

    fn land(&mut self, view: TabId, found: Result<Landing, String>, w: &Workers) {
        let landing = match found {
            Ok(landing) => landing,
            Err(why) => return self.set_status(why),
        };
        let Some(editor) = self.views.get_mut(&view) else { return };
        let carets = match landing {
            Landing::Gather(carets, whole_word) => return editor.gather(carets, whole_word),
            Landing::Center(anchor, cursor) => {
                editor.set_carets(vec![Caret { anchor, cursor, goal_col: None, primary: true }]);
                editor.center_cursor = true;
                return;
            }
            Landing::Step(carets) if carets.is_empty() => return,
            Landing::Step(carets) => carets,
        };
        editor.set_carets(carets);
        editor.follow_cursor = true;
        self.accept_find(view);
        self.report_matches(view);
        // The bands and the marks are about the row's query; a step with no row
        // is about a word, and nothing is drawn for it beyond the selection.
        self.request_matches(view, w);
    }

    /// Rewrite the match the carets are sitting on, and go to the next.
    ///
    /// The first press is safe by construction: with the carets somewhere else,
    /// nothing is on a match and this is exactly Next, which is what puts them
    /// on one. So the gesture is *look, then replace*, and there is no press of
    /// it that can rewrite text nobody was shown.
    pub(super) fn replace_next(&mut self, view: TabId, w: &Workers) {
        let Some(search) = self.buffer_search(view) else {
            return;
        };
        let replacement = self.shelves.get(&view).map(|s| s.replacement().to_string()).unwrap_or_default();
        let preserve = self.shelves.get(&view).and_then(|s| s.buffer()).is_some_and(|b| b.preserve);
        let replacement = search.pattern.replacement(&replacement, preserve);
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return;
        };
        // Which carets are on a match, and what each of them is to become. A
        // selection is on one when it is exactly a match — the same characters
        // in the same place — so a selection that merely overlaps one is not
        // replaced, it is stepped past.
        if doc.read_only {
            self.set_status("read-only");
            return;
        }
        let selected: Vec<Caret> = editor
            .carets()
            .iter()
            .filter(|caret| {
                let (start, end) = caret.range();
                (end > start || search.pattern.is_of_places()) && end <= doc.len_chars()
            })
            .copied()
            .collect();
        let asked: Vec<(usize, usize)> = selected.iter().map(Caret::range).collect();
        let mut on: Vec<Caret> = Vec::new();
        let mut fills: Vec<String> = Vec::new();
        for (caret, fill) in selected.iter().zip(search.replacements_at(&doc.text, &asked, &replacement)) {
            if let Some(fill) = fill {
                fills.push(fill);
                on.push(*caret);
            }
        }
        if on.is_empty() {
            self.find_step(view, true, w);
            return;
        }
        if let Some(editor) = self.views.get_mut(&view) {
            editor.set_carets(on);
        }
        self.edit(view, EditOp::Fill(fills), w);
        self.accept_find(view);
        // On to the next one, which is what makes this a gesture you can lean
        // on rather than one that has to be aimed each time.
        self.find_step(view, true, w);
    }

    /// Rewrite every match in this file, in one edit.
    ///
    /// The one place here that reads the whole document on the UI thread, and
    /// it is asked for: "replace all" is a question about the file, the answer
    /// has to be exact, and it happens once when a button is pressed rather
    /// than as anybody types. Every match becomes a caret, so it is one edit,
    /// one undo step, and the carets end up where the replacements are.
    pub(super) fn replace_in_file(&mut self, view: TabId, w: &Workers) {
        if self.buffer_query(view).is_none() {
            self.set_status("nothing to replace");
            return;
        }
        let Some(search) = self.buffer_search(view) else {
            return;
        };
        let replacement = self.shelves.get(&view).map(|s| s.replacement().to_string()).unwrap_or_default();
        let preserve = self.shelves.get(&view).and_then(|s| s.buffer()).is_some_and(|b| b.preserve);
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return;
        };
        if doc.read_only {
            self.set_status("read-only");
            return;
        }
        if self.waits_for_matches(view, &search, shelf::Waiting::ReplaceAll, w) {
            return;
        }
        let (Some(editor), Some(doc)) = (self.views.get(&view), self.doc_of(view)) else {
            return;
        };
        let (doc_id, version) = (editor.doc, doc.version);
        let known = self.find_matches(view).filter(|found| !found.truncated).map(|found| found.at.as_slice());
        let mut found = search.replacements(&doc.text, known, &search.pattern.replacement(&replacement, preserve));
        // In a tab of results, only the lines of files are anybody's to change.
        if let Some(linked) = doc.linked.as_deref() {
            found.retain(|(at, _)| linked.holds(*at));
        }
        if found.is_empty() {
            self.set_status("nothing found");
            return;
        }
        let carets: Vec<Caret> = found
            .iter()
            .enumerate()
            .map(|(index, ((at, end), _))| Caret {
                anchor: *at,
                cursor: *end,
                goal_col: None,
                primary: index == 0,
            })
            .collect();
        let fills: Vec<String> = found.into_iter().map(|(_, fill)| fill).collect();
        let count = carets.len();
        if let Some(editor) = self.views.get_mut(&view) {
            editor.set_carets(carets);
        }
        self.edit(view, EditOp::Fill(fills), w);
        self.accept_find(view);
        // Refused, and the edit has said why.
        if self.docs.get(doc_id).is_some_and(|doc| doc.version == version) {
            return;
        }
        if let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            buffer.replaced = true;
        }
        self.set_status(match count {
            1 => "replaced 1 match".to_string(),
            count => format!("replaced {count} matches"),
        });
    }

    /// Walk the query box back through the searches already made, and forward
    /// again to what was being typed.
    ///
    /// What was typed is kept beside the place in the list, so walking back
    /// past the end of the walk gives it back rather than leaving the box
    /// holding somebody else's question. Nothing runs: on the row about this
    /// file the view moves, because that is what every keystroke in that box
    /// does, and on the two that walk a tree the query is put in the box and
    /// Enter is left to mean the walk.
    pub(super) fn shelf_history(&mut self, view: TabId, older: bool) {
        if self.searches.is_empty() {
            return;
        }
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        let last = self.searches.len() - 1;
        let walked = match (shelf.history.clone(), older) {
            (None, true) => Some((0, shelf.query().to_string())),
            // Nothing newer than what is being typed.
            (None, false) => return,
            (Some((at, draft)), true) => Some(((at + 1).min(last), draft)),
            (Some((0, draft)), false) => {
                self.set_shelf_query(view, draft);
                if let Some(shelf) = self.shelves.get_mut(&view) {
                    shelf.history = None;
                }
                self.seek(view);
                return;
            }
            (Some((at, draft)), false) => Some((at - 1, draft)),
        };
        let Some((at, draft)) = walked else {
            return;
        };
        let query = self.searches[at].clone();
        self.set_shelf_query(view, query);
        if let Some(shelf) = self.shelves.get_mut(&view) {
            shelf.history = Some((at, draft));
        }
        self.seek(view);
    }

    /// Put text in the query box, leaving everything else about the row alone.
    pub(super) fn set_shelf_query(&mut self, view: TabId, text: String) {
        if let Some(field) = self.shelves.get_mut(&view).and_then(|s| s.field.as_mut()) {
            field.text = text;
        }
    }

    /// Whether the matches this view holds are still about the text on screen
    /// and the question in the box — and so whether the frame should ask for
    /// them again.
    ///
    /// Asked by the widget, once a frame, and it is two comparisons and a
    /// lookup: the answer to "is this stale" must never cost more than the
    /// answer it is about.
    pub fn wants_matches(&self, view: TabId) -> bool {
        let Some(shelf) = self.shelves.get(&view) else {
            return false;
        };
        let Some(buffer) = shelf.buffer() else {
            return false;
        };
        if shelf.query().is_empty() {
            return false;
        }
        let Some(editor) = self.views.get(&view) else {
            return false;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return false;
        };
        let (query, separators) = (buffer.query(shelf.query()), &self.settings_in(view).word_separators);
        let answered = !editor.matches.is_stale(doc.version)
            && editor.matches.get().is_some_and(|m| m.asks(&query, separators));
        let from = self.seek_from(view);
        let running = buffer.asked.as_ref().is_some_and(|asked| {
            asked.version == doc.version
                && asked.query == query
                && asked.separators == *separators
                && (from.is_none() || asked.from == from)
        });
        (from.is_some() || !answered) && !running
    }

    /// Ask the find worker where every match in this document is.
    ///
    /// One in flight per view (`Buffer::asked`): the frame asks again when the
    /// question has moved on, and the worker gives up the one before it.
    pub(super) fn request_matches(&mut self, view: TabId, w: &Workers) {
        if !self.wants_matches(view) {
            return;
        }
        let Some(query) = self.buffer_query(view) else {
            return;
        };
        let separators = self.settings_in(view).word_separators.clone();
        let from = self.seek_from(view);
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return;
        };
        // A rope snapshot is a refcount, not a copy: this is what makes handing
        // the whole document to a worker cheap enough to do on a keystroke.
        let text = doc.text.clone();
        let asked = shelf::Asked { version: doc.version, query, separators, from };
        if let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            buffer.asked = Some(asked.clone());
        }
        w.find.matches(crate::workers::find::Request { view, text, asked });
    }

    /// Say where the caret is in the answer: "3 of 17", which is the count the
    /// row deliberately does not carry.
    ///
    /// Only from the list the worker found, so it is silent until that has
    /// arrived — a number counted here would be a second walk of the document
    /// on the UI thread to say something the worker is already saying.
    ///
    /// Through [`AppState::find_matches`], which is the guarded way to read
    /// that list and the same one the marks are painted from: the look's
    /// answer (`sought`) and the occurrence step both report *before* the
    /// list's own reply, so reading the
    /// `Derived` directly would count against text that has moved on. The
    /// painter has already stopped drawing the marks by then, and a status
    /// line disagreeing with the rail beside it is the screen disagreeing with
    /// the state. Silence is the honest answer until the worker speaks.
    pub(super) fn report_matches(&mut self, view: TabId) {
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let at = editor.primary().range().0;
        let Some(found) = self.find_matches(view) else {
            return;
        };
        if found.at.is_empty() {
            // A pattern that does not compile finds nothing, and has already
            // said why; "no match" would say something else.
            let broken = found.query.pattern(&self.settings_in(view).word_separators).is_err();
            if !broken {
                self.set_status("no match");
            }
            return;
        }
        let total = found.at.len();
        let index = found.at.partition_point(|&(start, _)| start < at) + 1;
        let index = index.min(total);
        self.set_status(match found.truncated {
            true => format!("{index} of at least {total}"),
            false => format!("{index} of {total}"),
        });
    }
}

/// A box for one of the choices, ticked or not.
pub(super) fn choice_box(choice: shelf::Choice, on: bool) -> shelf::Button {
    shelf::Button::new(choice.caption(), Command::ShelfChoice(choice)).check(on).hinted(choice.hint())
}

/// Whether a choice is ticked on a row that matches like this and, when it
/// searches files, looks there.
pub(super) fn chosen(choice: shelf::Choice, how: &needle::Matching, looks: Option<(bool, shelf::Reach, bool)>) -> bool {
    let (without, reach, search_minified) = looks.unwrap_or_default();
    match choice {
        shelf::Choice::Lines => how.lines,
        shelf::Choice::AnyAccent => how.any_accent,
        shelf::Choice::Without => without,
        shelf::Choice::Gitignore => reach.gitignore,
        shelf::Choice::SkipList => reach.skip_list,
        shelf::Choice::Hidden => reach.hidden,
        shelf::Choice::Minified => reach.minified.unwrap_or(search_minified),
        shelf::Choice::Links => reach.links,
        shelf::Choice::Tabs => reach.tabs,
    }
}

impl AppState {
    /// Ask the row's question again as it now stands. What is on screen was
    /// found the other way, so it is not left to disagree with the row over it;
    /// nothing runs on an empty field.
    pub(super) fn ask_again(&mut self, view: TabId, w: &Workers) {
        self.rebuild_shelf_row(view);
        let Some(shelf) = self.shelves.get(&view) else { return };
        if shelf.buffer().is_some() {
            self.seek(view);
        } else if !shelf.query().is_empty() {
            self.run_shelf(view, w);
        }
    }

    /// What a match is has changed: the next row of its kind starts that way.
    pub(super) fn match_otherwise(&mut self, view: TabId, change: impl Fn(&mut needle::Matching), w: &Workers) {
        match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            Some(shelf::Kind::Buffer(buffer)) => {
                change(&mut buffer.how);
                self.buffer_how = buffer.how;
            }
            Some(shelf::Kind::Find(find)) => {
                change(&mut find.how);
                self.search_how = find.how;
            }
            _ => return,
        }
        self.ask_again(view, w);
    }

    pub(super) fn toggle_choice(&mut self, view: TabId, choice: shelf::Choice, w: &Workers) {
        match choice {
            shelf::Choice::Lines => return self.match_otherwise(view, |how| how.lines = !how.lines, w),
            shelf::Choice::AnyAccent => return self.match_otherwise(view, |how| how.any_accent = !how.any_accent, w),
            _ => {}
        }
        let preferred = self.find_settings.search_minified;
        let Some(shelf::Kind::Find(find)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) else { return };
        let reach = &mut find.reach;
        match choice {
            shelf::Choice::Without => find.without = !find.without,
            shelf::Choice::Gitignore => reach.gitignore = !reach.gitignore,
            shelf::Choice::SkipList => reach.skip_list = !reach.skip_list,
            shelf::Choice::Hidden => reach.hidden = !reach.hidden,
            shelf::Choice::Minified => reach.minified = Some(!reach.minified.unwrap_or(preferred)),
            shelf::Choice::Links => reach.links = !reach.links,
            shelf::Choice::Tabs => reach.tabs = !reach.tabs,
            shelf::Choice::Lines | shelf::Choice::AnyAccent => {}
        }
        self.search_without = find.without;
        self.search_reach = find.reach;
        self.ask_again(view, w);
    }

    pub(super) fn toggle_preserve_case(&mut self, view: TabId) {
                self.preserve_case = !self.preserve_case;
                match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                    Some(shelf::Kind::Buffer(buffer)) => buffer.preserve = self.preserve_case,
                    Some(shelf::Kind::Find(find)) => find.preserve = self.preserve_case,
                    _ => {}
                }
                // Nothing is searched again: this says what a replacement
                // *does*, not what a match *is*, so the hits on screen are
                // still the right hits.
                self.rebuild_shelf_row(view);
    }

    pub(super) fn matched(&mut self, view: TabId, version: u64, matches: crate::state::tab::Matches, w: &Workers) {
                // The job is over however this turns out, so it stops being the
                // one in flight before anything that can return: `wants_matches`
                // asks for nothing it believes is on its way, and a view left
                // believing it would never be marked or counted again.
                if let Some(shelf::Kind::Buffer(buffer)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
                    buffer.asked.take_if(|asked| asked.version == version && matches.asks(&asked.query, &asked.separators));
                }
                // Two guards, and they answer different questions: the version
                // says whether this is about the text on screen, and the query
                // says whether it is about the question in the box. A reply for
                // the query typed two keystrokes ago is about text that never
                // changed, so only the second one catches it.
                let Some(query) = self.buffer_query(view) else {
                    return;
                };
                if !matches.asks(&query, &self.settings_in(view).word_separators) {
                    return;
                }
                if let Some(editor) = self.views.get_mut(&view) {
                    editor.matches.accept(version, matches);
                }
                let is_said = self.shelves.get_mut(&view).is_some_and(|shelf| match &mut shelf.kind {
                    shelf::Kind::Buffer(buffer) => std::mem::take(&mut buffer.replaced),
                    _ => false,
                });
                if !is_said {
                    self.report_matches(view);
                }
                let waiting = self.shelves.get_mut(&view).and_then(|shelf| match &mut shelf.kind {
                    shelf::Kind::Buffer(buffer) => buffer.waiting.take(),
                    _ => None,
                });
                match waiting {
                    Some(shelf::Waiting::Step { forward }) => self.find_step(view, forward, w),
                    Some(shelf::Waiting::ReplaceAll) => self.replace_in_file(view, w),
                    None => {}
                }
    }

    pub(super) fn on_set_shelf_query(&mut self, view: TabId, text: String) {
                if let Some(shelf) = self.shelves.get_mut(&view) {
                    if let Some(field) = shelf.field.as_mut() {
                        field.text = text;
                    }
                    // Typing is a new question, so the box is showing what was
                    // typed rather than something walked back to.
                    shelf.history = None;
                }
                // Incremental: the view moves as the query grows, which is the
                // whole of what this row is for.
                if self.shelves.get(&view).is_some_and(|s| s.buffer().is_some()) {
                    self.seek(view);
                }
    }

    pub(super) fn set_shelf_mode(&mut self, view: TabId, mode: shelf::Match, w: &Workers) {
                if let Some(shelf::Kind::Files(files)) =
                    self.shelves.get_mut(&view).map(|s| &mut s.kind)
                {
                    files.mode = mode;
                    self.find_mode = mode;
                    // Picking how to match is picking it *for the query that is
                    // there*.
                    self.ask_again(view, w);
                }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn over(text: &str, carets: Vec<Caret>) -> (AppState, Workers, TabId) {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(Some(crate::testing::temp_path("row.rs")), Rope::from_str(text)));
        state.open_doc_tab(doc);
        let view = state.active_tab_id().unwrap();
        state.views.get_mut(&view).unwrap().set_carets(carets);
        state.apply(Action::FindInFile { view, pick: true }, &w);
        (state, w, view)
    }

    /// All at once and one by one come to what the text says they should, and
    /// one undo takes all of them back.
    #[test]
    fn replacing_is_what_replacing_in_the_text_is() {
        const PARTS: &[&str] = &["a", "ab", "b", "aa", "é", "😀", " ", "\n", "\r\n", "A", "\t", "$1", "\\"];
        let mut roll = crate::testing::dice(97);
        for _ in 0..400 {
            let mut some = |most: usize| (0..1 + roll(most)).map(|_| PARTS[roll(PARTS.len())]).collect::<String>();
            let (text, query, by) = (some(30), some(2).replace(['\r', '\n'], "a"), some(2).replace(['\r', '\n'], "z"));
            let wanted = text.replace(&query, &by);
            let at = roll(text.chars().count() + 1);
            for one_by_one in [false, true] {
                let (mut state, w, view) = over(&text, vec![Caret::at(at)]);
                let doc = state.views[&view].doc;
                state.apply(Action::SetShelfQuery { view, text: query.clone() }, &w);
                if !state.shelves[&view].buffer().unwrap().how.case {
                    state.apply(Action::ToggleShelfCase { view }, &w);
                }
                state.apply(Action::SetShelfReplacement { view, text: by.clone() }, &w);
                let said = format!("{query:?} by {by:?} in {text:?} from {at}");
                if one_by_one {
                    // What is put in may be a match itself, with what is beside it.
                    if !by.contains(['a', 'b', 'é', '😀', ' ', 'A', '\t', '$', '1', '\\']) {
                        for _ in 0..2 * text.matches(&query).count() + 2 {
                            state.apply(Action::ReplaceNext { view }, &w);
                        }
                        let left = state.docs[doc].text.to_string();
                        assert!(!left.contains(&query), "{left:?}: {said}");
                        assert_eq!(left.matches('z').count(), wanted.matches('z').count(), "{left:?}: {said}");
                    }
                    continue;
                }
                state.apply(Action::ReplaceAll { view }, &w);
                assert_eq!(state.docs[doc].text.to_string(), wanted, "{said}");
                state.apply(Action::Undo { tab: view }, &w);
                assert_eq!(state.docs[doc].text.to_string(), text, "{said}");
            }
        }
    }

    /// Where Escape goes back to moves with the text, as every caret does.
    #[test]
    fn the_place_a_search_goes_back_to_follows_the_text() {
        let (mut state, w, view) = over("one\ntwo\nthree\n", vec![Caret::at(14)]);
        let doc = state.views[&view].doc;
        let cut = Edit { start: 0, removed: "one\n".into(), inserted: String::new() };
        state.docs[doc].apply_edit(&cut);
        state.follow_edits(None, doc, &[cut]);
        state.apply(Action::DismissShelf { view }, &w);
        assert_eq!(state.views[&view].primary().range(), (10, 10));

        // And over the file being read again.
        let (mut state, w, view) = over("one\ntwo\nthree\n", vec![Caret::at(14)]);
        let path = state.docs[state.views[&view].doc].path.clone().unwrap();
        state.apply(Action::FileReloaded { path, text: Rope::from_str("three\n"), disk: None, compared: None }, &w);
        state.apply(Action::DismissShelf { view }, &w);
        assert_eq!(state.views[&view].primary().range(), (6, 6));
    }

    /// Typing in the text takes the search up: Escape leaves the reader there.
    #[test]
    fn typing_in_the_text_takes_the_search_up() {
        let (mut state, w, view) = over("one two\n", vec![Caret::at(0)]);
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(7)]);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("!".into()) }, &w);
        state.apply(Action::DismissShelf { view }, &w);
        assert_eq!(state.views[&view].primary().range(), (8, 8));
    }

    /// How long a pattern takes over a line is not found out on this thread:
    /// each of these would try every way there is to split a run of letters.
    #[test]
    fn a_slow_pattern_does_not_hold_the_window() {
        let line = format!("{}\n", "a".repeat(60));
        for action in [
            |view| Action::FindStep { view, forward: true },
            |view| Action::FindStep { view, forward: false },
            |view| Action::ReplaceAll { view },
        ] {
            let (mut state, w, view) = over(&format!("ab\n{line}"), vec![Caret::at(3)]);
            state.apply(Action::ToggleRegex { view }, &w);
            state.apply(Action::SetShelfQuery { view, text: "(a|a|a)+b".into() }, &w);
            let before = std::time::Instant::now();
            state.apply(action(view), &w);
            assert!(before.elapsed().as_millis() < 100, "{:?}", before.elapsed());
        }
    }

    /// A step is the same step however many carets take it at once.
    #[test]
    fn many_carets_step_as_each_would_alone() {
        let text = "ab x ab x ab x ab\n";
        for forward in [true, false] {
            let starts = [0, 4, 9, 12];
            let alone: Vec<(usize, usize)> = starts
                .iter()
                .map(|&at| {
                    let (mut state, w, view) = over(text, vec![Caret::at(at)]);
                    state.apply(Action::SetShelfQuery { view, text: "ab".into() }, &w);
                    state.apply(Action::FindStep { view, forward }, &w);
                    state.views[&view].primary().range()
                })
                .collect();
            let (mut state, w, view) = over(text, starts.iter().map(|&at| Caret::at(at)).collect());
            state.apply(Action::SetShelfQuery { view, text: "ab".into() }, &w);
            state.apply(Action::FindStep { view, forward }, &w);
            let mut expected = alone;
            expected.sort_unstable();
            expected.dedup();
            let together: Vec<_> = state.views[&view].carets().iter().map(Caret::range).collect();
            assert_eq!(together, expected);
        }
    }

    /// Nothing is said to be replaced where nothing may be.
    #[test]
    fn replacing_in_a_read_only_view_says_so() {
        let (mut state, w, view) = over("one one\n", vec![Caret::at(0)]);
        let doc = state.views[&view].doc;
        state.docs[doc].read_only = true;
        state.apply(Action::SetShelfQuery { view, text: "one".into() }, &w);
        state.apply(Action::ReplaceAll { view }, &w);
        assert_eq!(state.win().status, "read-only");
    }

    /// Apply what the find worker says until it owes nothing.
    fn answered(state: &mut AppState, w: &Workers, rx: &crossbeam_channel::Receiver<Action>, view: TabId) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            state.apply(Action::FindMatches { view }, w);
            let buffer = state.shelves[&view].buffer().unwrap();
            if buffer.asked.is_none() && buffer.waiting.is_none() && !state.wants_matches(view) {
                return;
            }
            assert!(std::time::Instant::now() < until, "the worker never answered");
            if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
                state.apply(action, w);
            }
        }
    }

    /// The row over a file finds, steps and replaces across lines and accents,
    /// with several carets as with one, and one undo takes it all back.
    #[test]
    fn a_file_is_searched_across_lines_and_accents() {
        let text = "caf\u{e9}\r\nbar\r\nx\r\nCAFE\r\nbar\r\n";
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let mut document = Document::new(Some(crate::testing::temp_path("row.txt")), Rope::from_str(text));
        document.line_ending = document::LineEnding::Crlf;
        let doc = state.docs.insert(document);
        state.open_doc_tab(doc);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::FindInFile { view, pick: false }, &w);
        state.apply(Action::ToggleRegex { view }, &w);
        state.apply(Action::ToggleChoice { view, choice: shelf::Choice::AnyAccent }, &w);
        state.apply(Action::SetShelfQuery { view, text: r"(cafe)\n(bar)".into() }, &w);
        answered(&mut state, &w, &rx, view);
        assert_eq!(state.views[&view].primary().range(), (0, 9));
        assert_eq!(state.win().status, "1 of 2");
        state.apply(Action::FindStep { view, forward: true }, &w);
        answered(&mut state, &w, &rx, view);
        assert_eq!(state.views[&view].primary().range(), (14, 23));

        // Both at once, each with its own groups, in the breaks of the file.
        state.views.get_mut(&view).unwrap().set_carets(vec![
            Caret { anchor: 0, cursor: 9, goal_col: None, primary: true },
            Caret { anchor: 14, cursor: 23, goal_col: None, primary: false },
        ]);
        state.apply(Action::SetShelfReplacement { view, text: r"$2\n$1".into() }, &w);
        let wanted = "bar\r\ncaf\u{e9}\r\nx\r\nbar\r\nCAFE\r\n";
        state.apply(Action::ReplaceNext { view }, &w);
        assert_eq!(state.docs[doc].text.to_string(), wanted);
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[doc].text.to_string(), text);

        state.apply(Action::ReplaceAll { view }, &w);
        answered(&mut state, &w, &rx, view);
        assert_eq!(state.docs[doc].text.to_string(), wanted);
        assert_eq!(state.win().status, "replaced 2 matches");
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[doc].text.to_string(), text);
    }

    /// What is selected is looked for as it is, whatever it would mean as a pattern.
    #[test]
    fn a_selection_is_looked_for_as_text() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(None, Rope::from_str("fig[0](x)\nfig0x\nfig[0](x)\n")));
        state.open_doc_tab(doc);
        let view = state.active_tab_id().unwrap();
        let select = |state: &mut AppState, anchor, cursor| state.views.get_mut(&view).unwrap().set_carets(vec![Caret { anchor, ..Caret::at(cursor) }]);
        state.apply(Action::FindInFile { view, pick: false }, &w);
        state.apply(Action::ToggleRegex { view }, &w);
        select(&mut state, 0, 9);
        state.apply(Action::FindInFile { view, pick: true }, &w);
        answered(&mut state, &w, &rx, view);
        assert_eq!(state.find_matches(view).unwrap().at, [(0, 9), (16, 25)]);
        state.apply(Action::DismissShelf { view }, &w);
        select(&mut state, 3, 6);
        state.apply(Action::FindInFile { view, pick: false }, &w);
        answered(&mut state, &w, &rx, view);
        assert_eq!(state.find_matches(view).unwrap().at, [(3, 6), (19, 22)]);
    }

    /// A pattern of places finds each, steps on from the one it is at, and puts
    /// text there. The line after the last break is none.
    #[test]
    fn a_place_is_found_and_replaced() {
        for (query, with, places, after_one, all) in [
            ("^", "- ", vec![0, 4, 9], "- fig\npear\nplum\n", "- fig\n- pear\n- plum\n"),
            ("$", ";", vec![3, 8, 13], "fig;\npear\nplum\n", "fig;\npear;\nplum;\n"),
            ("(?=[ae])", "_", vec![5, 6], "fig\np_ear\nplum\n", "fig\np_e_ar\nplum\n"),
        ] {
            let (w, rx) = Workers::new();
            let mut state = AppState::default();
            let doc = state.docs.insert(Document::new(None, Rope::from_str("fig\npear\nplum\n")));
            state.open_doc_tab(doc);
            let view = state.active_tab_id().unwrap();
            state.apply(Action::FindInFile { view, pick: false }, &w);
            state.apply(Action::ToggleRegex { view }, &w);
            state.apply(Action::SetShelfQuery { view, text: query.into() }, &w);
            state.apply(Action::SetShelfReplacement { view, text: with.into() }, &w);
            answered(&mut state, &w, &rx, view);
            for forward in [true, false] {
                let mut at = vec![state.views[&view].primary().range()];
                for _ in 0..places.len() {
                    state.apply(Action::FindStep { view, forward }, &w);
                    answered(&mut state, &w, &rx, view);
                    at.push(state.views[&view].primary().range());
                }
                let mut wanted: Vec<_> = places.iter().map(|&at| (at, at)).collect();
                wanted.push(wanted[0]);
                if !forward {
                    wanted.reverse();
                }
                assert_eq!(at, wanted, "{query} {forward}");
            }
            state.apply(Action::ReplaceNext { view }, &w);
            answered(&mut state, &w, &rx, view);
            assert_eq!(state.docs[doc].text.to_string(), after_one, "{query}");
            assert_eq!(state.views[&view].primary().range().0, places[1] + with.len(), "{query}: on to the next");
            state.apply(Action::Undo { tab: view }, &w);
            state.apply(Action::ReplaceAll { view }, &w);
            answered(&mut state, &w, &rx, view);
            assert_eq!(state.docs[doc].text.to_string(), all, "{query}");
        }
    }

    /// Of the lines selected, not of the one the selection only reached.
    #[test]
    fn a_place_is_found_in_the_lines_selected() {
        let (mut state, w, view) = over("fig\npear\nplum\n", vec![Caret { anchor: 0, ..Caret::at(9) }]);
        state.apply(Action::ToggleRegex { view }, &w);
        state.apply(Action::SetShelfQuery { view, text: "^".into() }, &w);
        let search = needle::Query { within: Some([(0, 9)].into()), ..state.buffer_query(view).unwrap() }.search("").unwrap();
        assert_eq!(search.every(&Rope::from_str("fig\npear\nplum\n"), usize::MAX, &|| true), [(0, 0), (4, 4)]);
    }

    /// Turned on before anything is typed: what is selected is the question too.
    #[test]
    fn a_selection_can_be_searched_before_there_is_a_question() {
        let (mut state, w, view) = over("fafafa fa\n", vec![Caret { anchor: 0, ..Caret::at(6) }]);
        state.apply(Action::ToggleInSelection { view }, &w);
        assert_eq!(state.buffer_query(view).unwrap().within.as_deref(), Some(&[(0, 6)][..]));
        // Another one, selected since.
        state.apply(Action::ToggleInSelection { view }, &w);
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret { anchor: 5, ..Caret::at(9) }]);
        state.apply(Action::ToggleInSelection { view }, &w);
        assert_eq!(state.buffer_query(view).unwrap().within.as_deref(), Some(&[(5, 9)][..]));
    }
}
