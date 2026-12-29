//! Searches over the folders on show: by name, and by what is in the files.

use super::file_search::{chosen, choice_box, selected_words};
use super::*;

impl AppState {
    /// Open a tab that answers "which files under here are called something
    /// like this".
    ///
    /// **A tab per search, always.** Two searches are two questions — these
    /// folders for one name, that folder for another — and the answers are
    /// meant to be read side by side, so asking again never takes the last
    /// answer down. That is not the fourth rule's "one buffer per file": these
    /// buffers are not files, and there is nothing about two of them that could
    /// disagree. What keeps the answers apart is the generation each shelf is
    /// asking under, which is unique across the editor and is how a reply finds
    /// its tab.
    pub(super) fn find_files_named(&mut self, scopes: Vec<PathBuf>, w: &Workers) {
        // A file that was right-clicked scopes to the folder holding it: the
        // question is about names under somewhere, and a file is not a
        // somewhere. Which of the two a path is comes from the tree — the
        // listing that put the row on screen already said so — rather than
        // from asking the disk on this thread. Two rows picked are two
        // folders, and duplicates collapse: two files in one folder are the
        // same somewhere twice, and walking it twice would answer twice.
        let mut roots: Vec<PathBuf> = Vec::new();
        for path in scopes {
            let root = match self.tree_cache.is_dir(&path) {
                true => path,
                false => path.parent().map(|p| p.to_path_buf()).unwrap_or(path),
            };
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        // How the row was last left is how the next one comes up: somebody who
        // searches case-sensitively is usually about to do it again, and having
        // to say so per tab would be the tab counting against them.
        let files = shelf::Files {
            mode: self.find_mode,
            case: self.find_case,
            roots,
            generation: 0,
            found: 0,
            asked: std::sync::Arc::default(),
        };
        self.open_find_tab(files, String::new(), true, w);
    }

    /// The tab itself: an empty answer, and the row that will fill it.
    pub(super) fn open_find_tab(
        &mut self,
        files: shelf::Files,
        query: String,
        grab: bool,
        w: &Workers,
    ) -> Option<TabId> {
        let shelf = self.files_shelf(&files, query.clone(), grab, false);
        self.open_shelf_tab(files_title(&query), shelf, w)
    }

    /// A tab that is somewhere an answer will arrive, with the row that asked
    /// for it above. Both searches open one, and they want the same tab.
    pub(super) fn open_shelf_tab(
        &mut self,
        title: String,
        shelf: shelf::Shelf,
        w: &Workers,
    ) -> Option<TabId> {
        // Empty, plain text, and *editable*: what arrives is a list of lines,
        // there is nothing in a path to colour and nothing one language to
        // colour in a hit, and a list is something people cut down — delete
        // the lines they were not after, keep the ones they were, paste them
        // somewhere. It has no file behind it, so there is nothing on disk for
        // an edit here to be out of step with.
        let mut document = Document::composed(
            title,
            Rope::new(),
            Language::PlainText,
            Vec::new(),
        );
        document.read_only = false;
        let doc = self.docs.insert(document);
        self.open_doc_tab(doc);
        let view = self.active_tab_id();
        if let Some(view) = view {
            self.shelves.insert(view, shelf);
        }
        self.request_highlight(doc, w);
        view
    }

    /// The tab whose shelf is asking this question, if it is still open.
    ///
    /// Bounded by the shelves there are, which is at most one per open tab.
    pub(super) fn files_view(&self, generation: u64) -> Option<TabId> {
        self.shelves
            .iter()
            .find(|(_, shelf)| shelf.files().is_some_and(|f| f.generation == generation))
            .map(|(id, _)| *id)
    }

    /// What the find-files shelf says and offers, at each of the moments it
    /// has: nothing typed, a walk running, an answer arrived. One place, so the
    /// row cannot say two different things about one state.
    pub(super) fn files_shelf(
        &self,
        files: &shelf::Files,
        query: String,
        grab: bool,
        running: bool,
    ) -> shelf::Shelf {
        // Where it is looking, and nothing else. How many it found is a *count*
        // — a number that changes while a walk runs — and the status line is
        // where this editor puts those; on the row it would be a figure moving
        // beside the field being typed in.
        let message = match running {
            true => format!("looking through {}…", self.scope_words(&files.roots)),
            false => format!("in {}", self.scope_words(&files.roots)),
        };
        // The case box first, then the three modes as three buttons rather
        // than one that cycles: which one is in force is the thing you need to
        // know, and a cycling button can only say what it is about to become.
        let mut buttons =
            vec![shelf::Button::new("Aa", Command::ShelfCase)
                .check(files.case)
                .hinted("match capitals")];
        buttons.extend(shelf::Match::ALL.iter().map(|mode| {
            shelf::Button::new(mode.caption(), Command::ShelfMode(*mode)).on(*mode == files.mode)
        }));
        // One button, two words: while a walk is out there the thing you want
        // is to call it off, and a Search beside a Stop would be an offer to
        // start a second one over the top of the first.
        buttons.push(match running {
            true => shelf::Button::new("Stop", Command::StopShelf).hinted("call the walk off"),
            false => shelf::Button::new("Search", Command::RunShelf).hinted("or press Enter"),
        });
        shelf::Shelf {
            kind: shelf::Kind::Files(files.clone()),
            field: Some(shelf::Field {
                text: query,
                hint: "File name…".into(),
                grab,
            }),
            // Nothing to write: a file's *name* is not something this row
            // rewrites, and a box that did nothing would be a box to type in.
            replace: None,
            message,
            buttons,
            busy: running,
            history: None,
        }
    }

    /// The folders a find-files shelf is looking through, as words.
    ///
    /// Relative to the folder it is in, because that is what the user calls them:
    /// `src/ui` is where they are, and `/home/…/project/src/ui` is the same
    /// answer with the part they already know in front of it. A folder outside
    /// every folder on show has nothing to be relative to and is said in full.
    pub(super) fn scope_words(&self, scoped: &[PathBuf]) -> String {
        let roots = self.folders();
        // Nothing was scoped, so it is looking through all of them — said the
        // same way the scoped case is, since that is what it is doing.
        if scoped.is_empty() {
            if roots.is_empty() {
                return "no folder open".to_string();
            }
            return roots
                .iter()
                .map(|root| short_root(root, &roots))
                .collect::<Vec<_>>()
                .join(", ");
        }
        scoped
            .iter()
            .map(|root| short_root(root, &roots))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Say the row again from what the shelf now holds, keeping what is typed
    /// and whether a walk is out there.
    pub(super) fn rebuild_files_shelf(&mut self, view: TabId, running: bool) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        let Some(files) = shelf.files().cloned() else {
            return;
        };
        let query = shelf.query().to_string();
        let grab = shelf.field.as_ref().is_some_and(|f| f.grab);
        let history = shelf.history.clone();
        let rebuilt = shelf::Shelf { history, ..self.files_shelf(&files, query, grab, running) };
        self.shelves.insert(view, rebuilt);
    }

    /// Ask again, with what the field says now.
    ///
    /// The generation is bumped first, so everything still arriving from the
    /// last question is dropped rather than appended under this one — the tab
    /// is the answer to one query, and two answers interleaved is a list that
    /// is true of neither.
    pub(super) fn run_find_files(&mut self, view: TabId, w: &Workers) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        let Some(files) = shelf.files().cloned() else {
            return;
        };
        let query = shelf.query().to_string();
        let mut roots = files.roots.clone();
        if roots.is_empty() {
            roots.extend(self.folders());
        }
        if query.is_empty() {
            self.set_status("type what the file is called");
            return;
        }
        if roots.is_empty() {
            // The same as a search with nowhere to search: ask which folder
            // and find in it, rather than saying no and leaving the user to
            // work out what to do about it.
            self.apply(Action::AskForFolder(Box::new(Action::RunShelf { view })), w);
            return;
        }
        // Compiled here rather than on the walk: a pattern that will not
        // compile is an answer the user needs *now*, in the window they typed
        // it in, and it costs one compile of one short pattern on the key that
        // asked for the search — no file is touched by it.
        if files.mode == shelf::Match::Regex
            && let Some(error) = syntect::parsing::Regex::try_compile(&query) {
                self.set_status(format!("not a regex: {error}"));
                return;
            }
        self.find_generation += 1;
        let generation = self.find_generation;
        let files = shelf::Files {
            generation,
            found: 0,
            ..files
        };
        // Asking supersedes: the walk still out there is told to stop rather
        // than left to finish a question nobody is asking any more. Written
        // before anything else, because from here on the answers it is still
        // sending are answers to nobody.
        files.asked.store(generation, std::sync::atomic::Ordering::Relaxed);
        let grab = shelf.field.as_ref().is_some_and(|f| f.grab);
        let rebuilt = self.files_shelf(&files, query.clone(), grab, true);
        self.shelves.insert(view, rebuilt);
        // The list on screen answered the last question. It goes now rather
        // than when the first path arrives: a list that is no longer true of
        // the row above it must not be readable for the length of a walk.
        self.empty_answer_tab(view, files_title(&query));
        self.set_status(format!("looking through {}…", self.scope_words(&files.roots)));
        // The same one list every query box walks. A name and a word are
        // different kinds of question, but they are typed into the same box by
        // the same person a minute apart, and two lists would mean a rule about
        // which of them Up meant.
        self.remember_search(query.clone());
        w.fs.find_files(
            roots,
            query,
            files.mode,
            files.case,
            self.find_settings.ignore.clone(),
            generation,
            std::sync::Arc::downgrade(&files.asked),
        );
    }

    /// Call off the walk this shelf is waiting on.
    ///
    /// The generation moves, so what is already on its way back is dropped and
    /// the walk stops at the next entry. What it found by then stays on screen:
    /// it is a true answer to the question, just not the whole of it, and
    /// throwing it away would be the button costing the user the part that had
    /// arrived.
    pub(super) fn stop_find_files(&mut self, view: TabId) {
        let Some(files) = self.shelves.get(&view).and_then(|s| s.files()) else {
            return;
        };
        let found = files.found;
        self.find_generation += 1;
        let generation = self.find_generation;
        files.asked.store(generation, std::sync::atomic::Ordering::Relaxed);
        if let Some(shelf::Kind::Files(files)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            files.generation = generation;
        }
        self.rebuild_files_shelf(view, false);
        self.set_status(format!("stopped at {found} files"));
    }

    /// Clear the answer under a shelf, and say in the tab what is being asked.
    pub(super) fn empty_answer_tab(&mut self, view: TabId, title: String) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        if let Some(doc) = self.docs.get_mut(doc_id) {
            doc.text = Rope::new();
            doc.label = Some(title);
            doc.version += 1;
            doc.dirty.everything_from(0);
            // Whatever was typed into the last answer went with it: this is a
            // different list, and an undo back into the one before it would
            // put lines in that no longer belong to anything.
            doc.history.forget();
            doc.highlights.stale();
        }
        for view in self.views.values_mut().filter(|v| v.doc == doc_id) {
            view.clamp(0);
            view.scroll_y = 0.0;
            view.scroll_row = 0;
        }
    }

    /// Paths that matched, appended as they are found.
    ///
    /// Appended rather than rebuilt: the answer arrives in batches, and
    /// rewriting the whole document per batch would cost the list once per
    /// two hundred files instead of once.
    pub(super) fn files_named(&mut self, generation: u64, paths: Vec<String>, done: bool) {
        if self.anything_named(generation, &paths, done) {
            return;
        }
        // The tab asking this question — not "the find-files tab", of which
        // there may be several, each waiting on a walk of its own.
        let Some(view) = self.files_view(generation) else {
            return;
        };
        let found = self
            .shelves
            .get(&view)
            .and_then(|s| s.files())
            .map(|f| f.found + paths.len())
            .unwrap_or(0);
        if let Some(shelf::Kind::Files(files)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            files.found = found;
        }
        self.list_paths(view, &paths);
        self.rebuild_files_shelf(view, !done);
        // The count, where counts go, and exact: nothing is capped, so the
        // number at the end is how many files there are. While the walk runs it
        // is what has been found so far, so a long walk says it is getting
        // somewhere.
        self.set_status(match (done, found) {
            (false, found) => format!("{found} files…"),
            (true, 0) => "no file matches".to_string(),
            (true, 1) => "1 file".to_string(),
            (true, found) => format!("{found} files"),
        });
    }


    /// Paths at the end of a tab that lists them, one a line. No highlight is
    /// asked for, since there is nothing in a path to colour, and no caret is
    /// moved: the list is read from the top, not followed like output.
    fn list_paths(&mut self, view: TabId, paths: &[String]) {
        let Some(doc) = self.views.get(&view).map(|v| v.doc).and_then(|d| self.docs.get_mut(d)) else { return };
        if paths.is_empty() {
            return;
        }
        let at = doc.len_chars();
        let mut text = paths.join("\n");
        if at > 0 {
            text.insert(0, '\n');
        }
        doc.apply_edit(&Edit { start: at, removed: String::new(), inserted: text });
    }

    /// The other half of that gesture: what is *in* the files under the folders
    /// on show, and what it is to become.
    ///
    /// A row and a tab, exactly as find-files is, and for the reasons written
    /// there: a tab per question, so two searches can be read side by side, and
    /// the answer a *document* rather than a list beside the text. That is what
    /// the sidebar panel this replaced could never be — a column eighteen
    /// characters wide holding lines of code, every one of them cropped, with
    /// no way to take a hit anywhere else.
    ///
    /// A hit is shown the way Sublime Text shows one: the file's path on a line
    /// of its own, then the lines found in it, numbered in the gutter as the
    /// file numbers them. Those lines are the file's (`state::linked`): typed
    /// in here, they change in the file, and "open what is under the cursor"
    /// on one opens it there.
    pub(super) fn start_find(&mut self, scopes: Vec<PathBuf>, w: &Workers) {
        // Files as well as folders: a file picked in the tree is searched
        // itself, not the folder around it.
        let find = shelf::Find {
            how: self.search_how,
            without: self.search_without,
            reach: self.search_reach,
            preserve: self.preserve_case,
            include: String::new(),
            context: self.search_context,
            context_lines: None,
            roots: scopes,
            generation: 0,
            found: 0,
            files: 0,
            asked: std::sync::Arc::default(),
            resume: None,
            then_replace: false,
            unsaved: Vec::new(),
        };
        // Ctrl+F on the tab that is already asking this is the caret going
        // back into the field, not a second tab: the chord is pressed far more
        // often than it is meant twice, and the answer on screen is the answer
        // to what is in that field. Anywhere else it is a new question, which
        // is a tab of its own — the same rule find-files is written under, and
        // why two searches can be read side by side.
        if let Some(view) = self.active_shelf().filter(|v| self.shelves[v].find().is_some()) {
            let shelf = &self.shelves[&view];
            let query = shelf.query().to_string();
            let replacement = shelf.replacement().to_string();
            let running = shelf.busy;
            // The question this row is already asking, kept whole — its
            // generation and the walk's own `asked` most of all. A fresh one
            // here would leave a walk running that nothing could stop and its
            // answers arriving for a generation the shelf no longer has.
            let existing = shelf.find().unwrap();
            let scoped = shelf::Find {
                // Where it looks is the one thing this chord may have changed:
                // pressed over the tree it means what was picked there.
                roots: match find.roots.is_empty() {
                    true => existing.roots.clone(),
                    false => find.roots,
                },
                ..existing.clone()
            };
            let shelf = self.find_shelf(&scoped, query, replacement, true, running);
            self.shelves.insert(view, shelf);
            return;
        }
        // All of it is selected in the field, so typing asks something else.
        let selected = self
            .active_tab_id()
            .filter(|_| self.find_settings.find_selection)
            .and_then(|view| self.views.get(&view))
            .and_then(|editor| selected_words(editor, self.docs.get(editor.doc)?, find.how))
            .unwrap_or_default();
        let title = find_title(&selected);
        let shelf = self.find_shelf(&find, selected, String::new(), true, false);
        self.open_shelf_tab(title, shelf, w);
    }

    /// The tab whose shelf is asking a contents question, if it is still open.
    pub(super) fn find_view(&self, generation: u64) -> Option<TabId> {
        self.shelves
            .iter()
            .find(|(_, shelf)| shelf.find().is_some_and(|f| f.generation == generation))
            .map(|(id, _)| *id)
    }

    /// What the find-in-files shelf says and offers. One place, so the row
    /// cannot say two different things about one state — the same argument
    /// [`AppState::files_shelf`] is written under.
    pub(super) fn find_shelf(
        &self,
        find: &shelf::Find,
        query: String,
        replacement: String,
        grab: bool,
        running: bool,
    ) -> shelf::Shelf {
        let message = match running {
            true => format!("looking through {}…", self.searched_words(find)),
            false => format!("in {}", self.searched_words(find)),
        };
        // Case, then the search, then the thing that rewrites files — on the
        // replacement's own row, and never the answer the keyboard starts on:
        // the row goes up over what somebody was reading, and Replace All is
        // the one button here that changes files.
        let mut buttons = vec![
            shelf::Button::new("Aa", Command::ShelfCase)
                .check(find.how.case)
                .hinted("match capitals"),
            shelf::Button::new("Word", Command::ShelfWholeWord)
                .check(find.how.whole_word)
                .hinted("match whole words only"),
            shelf::Button::new("Regexp", Command::ShelfRegex)
                .check(find.how.regex)
                .hinted("the query is a regex; $1 in the replacement is its first group, \\n a line break, \\U and \\L capitals or none up to \\E, \\u and \\l for one letter"),
            shelf::Button::new("Keep case", Command::ShelfPreserveCase)
                .check(find.preserve)
                .hinted("a replacement wears the capitals of what it replaces")
                .replacing(),
            // The row draws the box for how many right after this one.
            shelf::Button::new("Context", Command::ShelfContext)
                .check(find.context)
                .hinted("show the lines around each match, as many as the box beside this says"),
        ];
        let looks = Some((find.without, find.reach, self.find_settings.search_minified));
        buttons.extend(shelf::Choice::ALL.map(|choice| choice_box(choice, chosen(choice, &find.how, looks)).choosing()));
        buttons.push(match running {
            true => shelf::Button::new("Stop", Command::StopShelf).hinted("call the walk off"),
            false => shelf::Button::new("Search", Command::RunShelf).hinted("or press Enter"),
        });
        buttons.push(
            shelf::Button::new("Replace All", Command::ReplaceAll)
                .hinted("replace every match in the results, after asking")
                .replacing(),
        );
        shelf::Shelf {
            kind: shelf::Kind::Find(find.clone()),
            field: Some(shelf::Field {
                text: query,
                hint: "Find…".into(),
                grab,
            }),
            replace: Some(shelf::Field {
                text: replacement,
                hint: "Replace with…".into(),
                // Never this one: the caret starts in the question, and a row
                // that put it in the replacement would have the first thing
                // typed go somewhere it cannot be seen to matter.
                grab: false,
            }),
            message,
            buttons,
            busy: running,
            history: None,
        }
    }

    /// Where a search in files looks, as words.
    fn searched_words(&self, find: &shelf::Find) -> String {
        match find.reach.tabs {
            true => "the open tabs".to_string(),
            false => self.scope_words(&find.roots),
        }
    }

    /// What the tabs of every window show that can be searched, and what each is
    /// called: its path, or a name nothing else here has.
    fn open_in_tabs(&self) -> Vec<(PathBuf, DocId)> {
        let mut found: Vec<(PathBuf, DocId)> = Vec::new();
        for tab in self.windows.iter().flat_map(|win| &win.tabs) {
            let Some(id) = self.views.get(&tab.id).map(|view| view.doc) else { continue };
            let Some(doc) = self.docs.get(id).filter(|doc| doc.path.is_some() || doc.is_untitled()) else { continue };
            if found.iter().any(|(_, known)| *known == id) {
                continue;
            }
            let called = doc.title();
            let names = std::iter::once(called.clone()).chain((2..).map(|n| format!("{called} ({n})"))).map(PathBuf::from);
            let is_free = |name: &PathBuf| !found.iter().any(|(known, _)| known == name);
            if let Some(name) = doc.path.clone().or_else(|| names.into_iter().find(is_free)) {
                found.push((name, id));
            }
        }
        found
    }

    /// Say the row again from what the shelf now holds, keeping what is typed
    /// in both boxes and whether a walk is out there.
    pub(super) fn rebuild_find_shelf(&mut self, view: TabId, running: bool) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        let Some(find) = shelf.find().cloned() else {
            return;
        };
        let query = shelf.query().to_string();
        let replacement = shelf.replacement().to_string();
        let grab = shelf.field.as_ref().is_some_and(|f| f.grab);
        let history = shelf.history.clone();
        let rebuilt = shelf::Shelf { history, ..self.find_shelf(&find, query, replacement, grab, running) };
        self.shelves.insert(view, rebuilt);
    }

    /// Ask again what the search answering into `doc` is asking, whichever view
    /// of it the row is over. `false` when no search is.
    pub(super) fn refresh_search(&mut self, doc: DocId, w: &Workers) -> bool {
        let Some(view) = self.searched_from(doc) else { return false };
        self.run_shelf(view, w);
        true
    }

    /// The view whose search this document is the answer to, if it is one.
    pub(super) fn searched_from(&self, doc: DocId) -> Option<TabId> {
        let asking = self.shelves.iter().find(|(view, shelf)| {
            (shelf.find().is_some() || shelf.files().is_some()) && self.views.get(view).is_some_and(|v| v.doc == doc)
        });
        asking.map(|(view, _)| *view)
    }

    /// The tab of results under a view, when it is one.
    pub(super) fn results_doc(&self, view: TabId) -> Option<DocId> {
        let doc = self.views.get(&view)?.doc;
        self.docs.get(doc)?.linked.is_some().then_some(doc)
    }

    /// Ask again, with what the field says now. The generation is bumped first,
    /// for the reason [`AppState::run_find_files`] gives: two answers
    /// interleaved is a list that is true of neither.
    pub(super) fn run_find_in_files(&mut self, view: TabId, w: &Workers) {
        let Some(shelf) = self.shelves.get(&view) else {
            return;
        };
        let Some(find) = shelf.find().cloned() else {
            return;
        };
        let query = shelf.query().to_string();
        let replacement = shelf.replacement().to_string();
        let mut roots = find.roots.clone();
        if roots.is_empty() {
            roots.extend(self.folders());
        }
        if query.is_empty() {
            self.set_status("type what to look for");
            return;
        }
        // Compiled here rather than on the walk: a pattern that will not
        // compile is an answer the user needs now, in the row they typed it in.
        let separators = self.settings().word_separators.clone();
        let pattern = match needle::Pattern::new(&query, find.how, &separators) {
            Ok(pattern) => pattern,
            Err(error) => {
                self.set_status(format!("not a regex: {error}"));
                return;
            }
        };
        if let Err(error) = crate::workers::fs::Included::new(&find.include, Path::new("")) {
            self.set_status(format!("which files: {error}"));
            return;
        }
        if roots.is_empty() && !find.reach.tabs {
            // Nowhere to look is a question, not a refusal — the same answer
            // find-files gives: ask which folder, and search it when it lands.
            self.apply(Action::AskForFolder(Box::new(Action::RunShelf { view })), w);
            return;
        }
        self.search_generation += 1;
        let generation = self.search_generation;
        let tabs = if find.reach.tabs { self.open_in_tabs() } else { Vec::new() };
        // A channel per run: replacing the last one's sender wakes a walk that
        // was waiting to be told whether to go on, and it ends.
        let (resume, resumed) = crossbeam_channel::unbounded();
        let find = shelf::Find {
            generation,
            found: 0,
            files: 0,
            resume: Some(resume),
            then_replace: false,
            unsaved: tabs.iter().filter(|(name, _)| name.is_relative()).cloned().collect(),
            ..find
        };
        // Asking supersedes: the walk still out there is told to stop rather
        // than left answering a question nobody has any more.
        find.asked.store(generation, std::sync::atomic::Ordering::Relaxed);
        let grab = shelf.field.as_ref().is_some_and(|f| f.grab);
        let rebuilt = self.find_shelf(&find, query.clone(), replacement, grab, true);
        self.shelves.insert(view, rebuilt);
        // The hits on screen answered the last question, and go now rather than
        // when the first of the new ones arrives.
        // The files the last answer held open go with it, unless something
        // typed through it is not saved yet.
        let last = self
            .views
            .get(&view)
            .and_then(|v| self.docs.get_mut(v.doc))
            .and_then(|doc| doc.linked.take());
        let surfaced = last.map_or(0, |last| self.drop_links(*last, true, w));
        self.empty_answer_tab(view, find_title(&query));
        let scope = match find.include.trim() {
            "" => self.searched_words(&find),
            include => format!("{}, files {include}", self.searched_words(&find)),
        };
        // Names of files are a plain list, as Find Files Named gives: there is
        // no line of theirs to show.
        let asked = self.find_asked(view);
        if let Some(asked) = asked.filter(|asked| !asked.without)
            && let Some(doc) = self.views.get(&view).and_then(|v| self.docs.get_mut(v.doc))
        {
            let head = format!("{}\n", found::count(0, 0));
            doc.apply_edit(&Edit {
                start: 0,
                removed: String::new(),
                inserted: head.clone(),
            });
            doc.history.mark_saved();
            doc.linked = Some(Box::new(Linked::new(asked, pattern, head)));
        }
        self.set_status(match surfaced {
            0 => format!("looking through {scope}…"),
            n => format!("looking through {scope}… ({n} files changed through the last results are open in tabs, unsaved)"),
        });
        // One list of questions for the editor, whichever box was typed in:
        // somebody who searched a tree for a word is as likely to look for it
        // in a file next as the other way round.
        self.remember_search(query.clone());
        // The open documents are searched as they are, saved or not: bounded
        // by what is open, and a rope is a refcount. All of them, since which
        // are under the roots is only known once the walk has resolved them.
        let open = self
            .docs
            .values()
            .filter_map(|doc| Some((doc.path.clone()?, doc.text.clone())))
            .chain(find.unsaved.iter().filter_map(|(name, doc)| Some((name.clone(), self.docs.get(*doc)?.text.clone()))))
            .collect();
        w.fs.search(crate::workers::fs::Search {
            roots,
            query,
            how: find.how,
            separators,
            without: find.without,
            context: find.around(self.find_settings.context()),
            limits: self.find_settings.limits(find.reach.minified),
            ignore: if find.reach.skip_list { self.find_settings.ignore.clone() } else { Vec::new() },
            reach: find.reach,
            include: find.include.clone(),
            only: find.reach.tabs.then(|| tabs.into_iter().map(|(name, _)| name).collect()),
            open,
            generation,
            asked: std::sync::Arc::downgrade(&find.asked),
            resume: resumed,
        });
    }

    /// Files, appended as they are found — in batches, for the reason
    /// [`AppState::files_named`] appends rather than rebuilds.
    pub(super) fn found_in_files(&mut self, generation: u64, files: Vec<found::FileHits>, left_out: found::LeftOut, done: bool) {
        // The tab asking this question — not "the find tab", of which there may
        // be several, each waiting on a walk of its own.
        let Some(view) = self.find_view(generation) else {
            return;
        };
        if self.shelves.get(&view).and_then(|s| s.find()).is_some_and(|find| find.without) {
            return self.found_without(view, &files, left_out, done);
        }
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        let (mut matches, mut count) = self
            .shelves
            .get(&view)
            .and_then(|s| s.find())
            .map_or((0, 0), |f| (f.found, f.files));
        matches += files.iter().map(|file| file.matches).sum::<usize>();
        count += files.len();
        let said = found::count(matches, count);
        let mut text = String::new();
        let mut head = None;
        if let Some(linked) = self.docs.get_mut(doc_id).and_then(|d| d.linked.as_mut()) {
            head = linked.retitle(format!("{said}\n"));
            for file in &files {
                text.push_str(&linked.append(file));
            }
        }
        if let Some(doc) = self.docs.get_mut(doc_id)
            && (head.is_some() || !text.is_empty())
        {
            // Not through the history: what the walk wrote is not an edit
            // anybody made, and undo must not take a file's hits away.
            let saved = doc.history.is_saved();
            if let Some(head) = &head {
                doc.apply_edit(head);
            }
            doc.apply_edit(&Edit {
                start: doc.len_chars(),
                removed: String::new(),
                inserted: text,
            });
            if saved {
                doc.history.mark_saved();
            }
        }
        // A longer count pushes everything under it along, the carets included.
        if let Some(head) = head {
            self.follow_views(None, doc_id, &[head]);
        }
        // A file that is open is already the buffer its lines are in.
        let unsaved = self.shelves.get(&view).and_then(|s| s.find()).map(|find| find.unsaved.clone()).unwrap_or_default();
        for file in &files {
            let is_it = |(name, _): &&(PathBuf, DocId)| *name == file.path;
            if let Some(doc) = self.doc_by_path(&file.path).or_else(|| unsaved.iter().find(is_it).map(|(_, doc)| *doc)) {
                self.link_doc_as(doc, &file.path);
            }
        }
        let then_replace = match self.shelves.get_mut(&view).map(|s| &mut s.kind) {
            Some(shelf::Kind::Find(find)) => {
                find.found = matches;
                find.files = count;
                done && std::mem::take(&mut find.then_replace)
            }
            _ => false,
        };
        self.rebuild_find_shelf(view, !done);
        self.set_status(match (done, matches) {
            (false, matches) => format!("{matches} matches…"),
            (true, 0) => format!("nothing found{}", left_out.said()),
            (true, _) => format!("{said}{}", left_out.said()),
        });
        if then_replace {
            self.ask_replace_all(view);
        }
    }

    /// The files that do not hold what was looked for.
    fn found_without(&mut self, view: TabId, files: &[found::FileHits], left_out: found::LeftOut, done: bool) {
        let paths: Vec<String> = files.iter().map(|file| file.path.to_string_lossy().into_owned()).collect();
        self.list_paths(view, &paths);
        let Some(shelf::Kind::Find(find)) = self.shelves.get_mut(&view).map(|s| &mut s.kind) else { return };
        find.files += files.len();
        let count = find.files;
        self.rebuild_find_shelf(view, !done);
        self.set_status(match (done, count) {
            (false, count) => format!("{} without it…", found::plural(count, "file", "files")),
            (true, 0) => format!("no file is without it{}", left_out.said()),
            (true, count) => format!("{} without it{}", found::plural(count, "file", "files"), left_out.said()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn searching(roots: &[&Path], query: &str) -> (AppState, Workers, crossbeam_channel::Receiver<Action>, TabId) {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        for root in roots {
            state.win_mut().tree.add_root(root.to_path_buf(), true);
        }
        state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view, text: query.into() }, &w);
        (state, w, rx, view)
    }

    /// A search is listed while it runs, and stopping its row stops it.
    #[test]
    fn a_search_is_stopped_through_the_indicator() {
        use crate::state::progress::{DELAY, Ended};
        let root = crate::testing::temp_path("search-row");
        std::fs::create_dir_all(&root).unwrap();
        // Enough of them that the walk is still at it when it is stopped.
        for n in 0..400 {
            std::fs::write(root.join(format!("{n}.txt")), "needle\n".repeat(200)).unwrap();
        }
        let (mut state, w, rx, view) = searching(&[&root], "needle");
        state.apply(Action::RunShelf { view }, &w);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let row = |state: &AppState| state.tasks().last_stoppable(std::time::Instant::now() + DELAY, Default::default());
        while row(&state).is_none() {
            assert!(std::time::Instant::now() < until, "it is not listed");
            state.apply(rx.recv_timeout(std::time::Duration::from_secs(10)).expect("something said"), &w);
        }
        let id = row(&state).unwrap();
        assert_eq!(state.tasks().get(id).unwrap().work.what, "Searching for needle");
        state.apply(Action::StopTask(id), &w);
        while state.shelves[&view].busy || state.tasks().get(id).is_some_and(|task| task.ended.is_none()) {
            assert!(std::time::Instant::now() < until, "it goes on");
            state.apply(rx.recv_timeout(std::time::Duration::from_secs(10)).expect("something said"), &w);
        }
        assert!(state.tasks().get(id).is_none_or(|task| task.ended == Some(Ended::Stopped)));
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The box says whether there is context and the number beside it how much,
    /// with the settings answering until a number is typed.
    #[test]
    fn the_row_says_how_much_context_a_match_has() {
        let root = crate::testing::temp_path("search-context");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "l1\nl2\nl3\nl4\nneedle\nl6\nl7\nl8\nl9\n").unwrap();
        let (mut state, w, rx, view) = searching(&[&root], "needle");
        let shown = |state: &mut AppState, rerun: bool| {
            if rerun {
                state.apply(Action::RunShelf { view }, &w);
            }
            settle(state, &w, &rx, view);
            let text = state.docs[state.views[&view].doc].text.to_string();
            text.lines().filter(|line| line.len() == 2 && line.starts_with('l')).count()
        };
        assert_eq!(shown(&mut state, true), state.find_settings.context() * 2);
        state.apply(Action::SetShelfContext { view, lines: Some(1) }, &w);
        assert_eq!(shown(&mut state, true), 2);
        // The box asks again by itself.
        state.apply(Action::ToggleContext { view }, &w);
        assert_eq!(shown(&mut state, false), 0);
        // A number typed is context asked for.
        state.apply(Action::SetShelfContext { view, lines: Some(3) }, &w);
        assert!(state.shelves[&view].find().unwrap().context);
        assert_eq!(shown(&mut state, true), 6);
        state.apply(Action::SetShelfContext { view, lines: None }, &w);
        assert_eq!(shown(&mut state, true), state.find_settings.context() * 2);
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// Apply what arrives until no walk is out for the view.
    fn settle(state: &mut AppState, w: &Workers, rx: &crossbeam_channel::Receiver<Action>, view: TabId) {
        while state.shelves[&view].busy {
            let action = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("the walk never answered");
            state.apply(action, w);
        }
    }

    /// F5 on a tab of results asks its question again, of the disk as it is.
    #[test]
    fn reloading_a_search_asks_it_again() {
        let root = crate::testing::temp_path("refresh");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("x.txt"), "nothing\n").unwrap();
        let (mut state, w, rx, view) = searching(&[&root], "a");
        state.apply(Action::RunShelf { view }, &w);
        settle(&mut state, &w, &rx, view);
        assert_eq!(state.win().status, "nothing found");

        std::fs::write(root.join("x.txt"), "anana\n").unwrap();
        let tab = state.win().active_tab.unwrap();
        state.apply(Action::ReloadTab(tab), &w);
        settle(&mut state, &w, &rx, view);
        let text = state.docs[state.views[&view].doc].text.to_string();
        assert!(text.contains("anana") && text.contains("3 matches in 1 file"), "{text}");

        // A list of files by name is a question too.
        state.apply(Action::FindFilesNamed { scopes: Vec::new() }, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view, text: "later".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        settle(&mut state, &w, &rx, view);
        std::fs::write(root.join("later.txt"), "").unwrap();
        let tab = state.win().active_tab.unwrap();
        state.apply(Action::ReloadTab(tab), &w);
        settle(&mut state, &w, &rx, view);
        assert!(state.docs[state.views[&view].doc].text.to_string().ends_with("later.txt"));
        crate::workers::delete::dir_all(&root).unwrap();
    }

    /// "The folders on show" is asked again each time, not kept from the first.
    #[test]
    fn a_folder_added_later_is_searched_too() {
        let (mut state, w, _rx, view) = searching(&[Path::new("/p")], "needle");
        state.apply(Action::RunShelf { view }, &w);
        state.win_mut().tree.add_root(PathBuf::from("/q"), true);
        state.apply(Action::RunShelf { view }, &w);
        let linked = state.docs[state.views[&view].doc].linked.as_ref().unwrap();
        assert!(linked.asked.roots.contains(&PathBuf::from("/q")), "{:?}", linked.asked.roots);
    }

    /// A Replace All whose search never ran, or was stopped, is over: the next
    /// ordinary search does not end in its question.
    #[test]
    fn a_replace_all_that_could_not_search_is_not_left_pending() {
        let (mut state, w, _rx, view) = searching(&[Path::new("/p")], "(");
        state.apply(Action::ToggleRegex { view }, &w);
        state.apply(Action::ReplaceAll { view }, &w);
        assert!(state.win().status.starts_with("not a regex"), "{}", state.win().status);
        assert!(!state.shelves[&view].find().unwrap().then_replace);

        state.apply(Action::SetShelfQuery { view, text: "x".into() }, &w);
        state.apply(Action::ReplaceAll { view }, &w);
        assert!(state.shelves[&view].find().unwrap().then_replace);
        state.apply(Action::StopShelf { view }, &w);
        assert!(!state.shelves[&view].find().unwrap().then_replace);
    }

    /// The files to look in are part of the question, and refused where they
    /// cannot be read.
    #[test]
    fn a_search_says_which_files_it_looks_in() {
        let (mut state, w, _rx, view) = searching(&[Path::new("/p")], "x");
        state.apply(Action::SetShelfInclude { view, text: "a{b".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        assert!(state.win().status.starts_with("which files"), "{}", state.win().status);
        assert!(!state.shelves[&view].busy);

        state.apply(Action::SetShelfInclude { view, text: "*.rs".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        let doc = state.views[&view].doc;
        assert_eq!(state.win().status, "looking through p, files *.rs…");
        assert_eq!(state.find_asked(view), state.docs[doc].linked.as_ref().map(|l| l.asked.clone()));
        state.apply(Action::SetShelfInclude { view, text: String::new() }, &w);
        assert_ne!(state.find_asked(view), state.docs[doc].linked.as_ref().map(|l| l.asked.clone()));
    }

    /// The count is on the first line from the first batch on, and growing
    /// longer moves the carets and the links under it, not what they are on.
    #[test]
    fn the_count_on_top_grows_without_moving_anything_off_its_place() {
        let root = crate::testing::temp_path("count");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.txt");
        std::fs::write(&file, "needle here\n").unwrap();
        let (mut state, w, _rx, view) = searching(&[&root], "needle");
        state.apply(Action::RunShelf { view }, &w);
        let generation = state.shelves[&view].find().unwrap().generation;
        let batch = |path: &Path, matches| found::FileHits {
            path: path.to_path_buf(),
            lines: vec![found::Line { line: 0, text: "needle here".into(), col: Some(0) }],
            matches,
        };
        let land = |state: &mut AppState, hits, done| {
            state.apply(Action::SearchResults { generation, files: vec![hits], left_out: Default::default(), done }, &w);
        };
        land(&mut state, batch(&file, 1), false);
        let doc = state.views[&view].doc;
        let text = |state: &AppState| state.docs[doc].text.to_string();
        assert!(text(&state).starts_with("1 match in 1 file\n\n"), "{}", text(&state));
        let chars = |text: &str, what: &str| text[..text.find(what).unwrap()].chars().count();
        let at = chars(&text(&state), "here");
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(at)]);

        land(&mut state, batch(&root.join("b.txt"), 1000), true);
        let said = text(&state);
        assert!(said.starts_with("1001 matches in 2 files\n\n") && said.ends_with("needle here"), "{said}");
        assert_eq!(state.views[&view].cursor(), chars(&said, "here"));
        let linked = state.docs[doc].linked.as_ref().unwrap();
        for (line, _) in said.lines().enumerate().filter(|(_, text)| *text == "needle here") {
            assert_eq!(linked.place(&state.docs[doc].text, line, |_| None).map(|(_, line)| line), Some(0));
        }
        assert!(!state.docs[doc].is_dirty());
        crate::workers::delete::dir_all(&root).unwrap();
    }

    /// A batch landing leaves the walk back through earlier searches where it is.
    #[test]
    fn a_batch_does_not_lose_the_place_in_the_history() {
        let (mut state, w, _rx, view) = searching(&[Path::new("/p")], "x");
        state.apply(Action::RunShelf { view }, &w);
        state.searches = vec!["x".into(), "older".into(), "oldest".into()];
        state.apply(Action::ShelfHistory { view, older: true }, &w);
        state.apply(Action::ShelfHistory { view, older: true }, &w);
        let generation = state.shelves[&view].find().unwrap().generation;
        state.apply(Action::SearchResults { generation, files: Vec::new(), left_out: Default::default(), done: false }, &w);
        state.apply(Action::ShelfHistory { view, older: true }, &w);
        assert_eq!(state.shelves[&view].query(), "oldest");
    }

    /// A match over a break goes from every file, whichever break it uses, and
    /// one undo in the tab of results brings it back.
    #[test]
    fn replacing_across_lines_in_files_is_replacing_in_each() {
        let root = crate::testing::temp_path("across");
        std::fs::create_dir_all(&root).unwrap();
        let was = [("a.txt", "one\ntwo\nx\none\ntwo\n"), ("b.txt", "0\r\none\r\ntwo\r\n"), ("c.txt", "one two\n")];
        for (name, text) in was {
            std::fs::write(root.join(name), text).unwrap();
        }
        for context in [false, true] {
            let (mut state, w, rx, view) = searching(&[&root], r"(one)\n(two)\n");
            state.search_context = context;
            if state.shelves[&view].find().unwrap().context != context {
                state.apply(Action::ToggleContext { view }, &w);
            }
            state.apply(Action::ToggleRegex { view }, &w);
            settle(&mut state, &w, &rx, view);
            assert_eq!(state.win().status, "3 matches in 2 files");
            state.apply(Action::SetShelfReplacement { view, text: r"$2\n".into() }, &w);
            state.apply(Action::ConfirmReplaceAll { view }, &w);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !state.win().status.starts_with("replaced") {
                assert!(std::time::Instant::now() < until, "{}", state.win().status);
                if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
                    state.apply(action, &w);
                }
                state.replace_when_ready(&w);
            }
            let text = |state: &AppState, name: &str| {
                let path = crate::disk::real(&root.join(name)).unwrap();
                state.doc_by_path(&path).map(|doc| state.docs[doc].text.to_string())
            };
            assert_eq!(text(&state, "a.txt").as_deref(), Some("two\nx\ntwo\n"));
            assert_eq!(text(&state, "b.txt").as_deref(), Some("0\r\ntwo\r\n"));
            // Asked for again, there is none of it left, and that is what is said.
            state.apply(Action::ConfirmReplaceAll { view }, &w);
            assert_eq!(state.win().status, "nothing left to replace");
            state.apply(Action::Undo { tab: view }, &w);
            assert_eq!(text(&state, "a.txt").as_deref(), Some(was[0].1));
            assert_eq!(text(&state, "b.txt").as_deref(), Some(was[1].1));
        }
        crate::workers::delete::dir_all(&root).unwrap();
    }

    /// Names alone, one a line, and nothing in them to replace.
    #[test]
    fn the_files_without_a_text_are_a_list_of_names() {
        let root = crate::testing::temp_path("names-without");
        std::fs::create_dir_all(&root).unwrap();
        for (name, text) in [("a.txt", "needle\n"), ("b.txt", "hay\n"), ("c.txt", "")] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let (mut state, w, rx, view) = searching(&[&root], "needle");
        state.apply(Action::ToggleChoice { view, choice: shelf::Choice::Without }, &w);
        settle(&mut state, &w, &rx, view);
        let real = crate::disk::real(&root).unwrap();
        let text = |state: &AppState| state.docs[state.views[&view].doc].text.to_string();
        let mut lines: Vec<String> = text(&state).lines().map(str::to_string).collect();
        lines.sort();
        assert_eq!(lines, ["b.txt", "c.txt"].map(|name| real.join(name).to_string_lossy().into_owned()));
        assert_eq!(state.win().status, "2 files without it");
        state.apply(Action::ReplaceAll { view }, &w);
        assert!(state.win().status.starts_with("nothing to replace"), "{}", state.win().status);
        assert!(!state.shelves[&view].busy);
        // And back to the lines that do.
        state.apply(Action::ToggleChoice { view, choice: shelf::Choice::Without }, &w);
        settle(&mut state, &w, &rx, view);
        assert!(text(&state).starts_with("1 match in 1 file\n"), "{}", text(&state));
        crate::workers::delete::dir_all(&root).unwrap();
    }

    /// A new search starts with what is selected on one line, unless told not
    /// to; the one already asking keeps its question.
    #[test]
    fn a_search_in_files_starts_with_the_selection() {
        for (wanted, selected, asks) in [(true, (4, 7), "two"), (false, (4, 7), ""), (true, (4, 4), ""), (true, (0, 7), "")] {
            let (w, _rx) = Workers::new();
            let find_settings = std::sync::Arc::new(crate::user::find::Find { find_selection: wanted, ..Default::default() });
            let mut state = AppState { find_settings, ..Default::default() };
            let doc = state.docs.insert(Document::new(Some(crate::testing::temp_path("picked.txt")), Rope::from_str("one\ntwo\n")));
            state.open_doc_tab(doc);
            let editor = state.active_tab_id().unwrap();
            let caret = Caret { anchor: selected.0, cursor: selected.1, goal_col: None, primary: true };
            state.views.get_mut(&editor).unwrap().set_carets(vec![caret]);
            state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
            let view = state.active_tab_id().unwrap();
            assert_eq!(state.shelves[&view].query(), asks);
            assert!(!state.shelves[&view].busy, "nothing is walked before Enter");
            state.apply(Action::SetShelfQuery { view, text: "typed".into() }, &w);
            state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
            assert_eq!(state.shelves[&view].query(), "typed");
        }
    }

    /// Every box changes its own answer and no other, is drawn as it stands, is
    /// how the next search starts, and makes the results another question's.
    #[test]
    fn every_choice_is_a_box_that_asks_again() {
        for choice in shelf::Choice::ALL {
            let (mut state, w, _rx, view) = searching(&[Path::new("/p")], "x");
            state.apply(Action::RunShelf { view }, &w);
            let ticked = |state: &AppState, view: TabId| -> Vec<bool> {
                let boxes = state.shelves[&view].buttons.iter();
                boxes.filter(|b| matches!(b.command, Command::ShelfChoice(_))).map(|b| b.on).collect()
            };
            let (before, asked) = (ticked(&state, view), state.find_asked(view));
            let generation = state.shelves[&view].find().unwrap().generation;
            let action = Command::ShelfChoice(choice).to_action_for(&state, &crate::keymap::command::Target::None).unwrap();
            state.apply(action, &w);
            let changed: Vec<shelf::Choice> =
                shelf::Choice::ALL.into_iter().zip(before.iter().zip(ticked(&state, view))).filter(|(_, (was, now))| *was != now).map(|(c, _)| c).collect();
            assert_eq!(changed, [choice]);
            assert_ne!(state.find_asked(view), asked, "{choice:?}");
            assert_ne!(state.shelves[&view].find().unwrap().generation, generation, "{choice:?}");
            let now = ticked(&state, view);
            state.apply(Action::NewFile, &w);
            state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
            let next = state.active_tab_id().unwrap();
            assert_ne!(next, view);
            assert_eq!(ticked(&state, next), now, "{choice:?}");
        }
    }

    /// With Open tabs ticked what is in a tab is searched, saved or never, and no
    /// folder; what is typed in the results lands in the buffer it is from.
    #[test]
    fn the_open_tabs_are_searched_alone() {
        let root = crate::testing::temp_path("open-tabs");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("closed.txt"), "needle on the disk\n").unwrap();
        let (mut state, w, rx, view) = searching(&[], "needle");
        for text in ["a needle\n", "x\nthe needle\n", "nothing\n"] {
            state.apply(Action::NewFile, &w);
            let tab = state.active_tab_id().unwrap();
            state.apply(Action::Edit { tab, op: EditOp::Paste(text.into()) }, &w);
        }
        state.apply(Action::FileLoaded { path: root.join("open.rs"), text: "needle in a file\n".into(), disk: None }, &w);
        let index = state.win().tabs.iter().position(|tab| tab.id == view).unwrap();
        state.apply(Action::SelectTab(index), &w);
        state.apply(Action::ToggleChoice { view, choice: shelf::Choice::Tabs }, &w);
        settle(&mut state, &w, &rx, view);
        let results = state.views[&view].doc;
        let said = |state: &AppState| state.docs[results].text.to_string();
        let text = said(&state);
        assert!(text.starts_with("3 matches in 3 files\n") && !text.contains("disk"), "{text}");
        assert!(state.shelves[&view].message.contains("the open tabs"));

        // Typed in the results of the second one.
        let at = text[..text.find("the needle").unwrap()].chars().count();
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(at)]);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("Z".into()) }, &w);
        assert!(said(&state).contains("Zthe needle"), "{}", said(&state));
        let holds = |state: &AppState, text: &str| state.win().tabs.iter().filter(|tab| tab.id != view).any(|tab| state.doc_of(tab.id).is_some_and(|doc| doc.text == text));
        assert!(holds(&state, "x\nZthe needle\n"));

        // And gone to, in its tab.
        state.open_found(view, &w);
        let front = state.active_tab_id().unwrap();
        assert_ne!(front, view);
        assert_eq!(state.doc_of(front).unwrap().text.to_string(), "x\nZthe needle\n");
        assert_eq!(state.views[&front].cursor(), 3);

        // Only the files asked for.
        state.apply(Action::SetShelfInclude { view, text: "*.rs".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        settle(&mut state, &w, &rx, view);
        assert!(said(&state).starts_with("1 match in 1 file\n"), "{}", said(&state));
        crate::workers::delete::dir_all(&root).unwrap();
    }
}
