//! Asking the language server, and what its answers do.

use super::*;
use super::found::plural;
use std::sync::Arc;
use crate::workers::lsp::{Abilities, Overloads, Registry, ServerId, Signature, ASKED_OF_ALL, DRAWN};
use popup::Others;

/// Whether an answer is TypeScript not saying what a type is. It does so for
/// one in a JSDoc comment of a file it has not had a reason to check yet.
fn unresolved(markdown: &str) -> bool {
    markdown.contains("/*unresolved*/")
}

/// How many overloads a hover says there are besides the one it shows:
/// TypeScript's `(+2 overloads)`.
fn more_overloads(markdown: &str) -> Option<usize> {
    let (before, _) = markdown.split_once(" overload")?;
    before.rsplit_once("(+")?.1.parse().ok()
}

/// `by` steps on from `at` in a ring of `count`.
fn around(at: usize, by: isize, count: usize) -> usize {
    (at as isize + by).rem_euclid(count.max(1) as isize) as usize
}

/// How long a selection waits to be told what holds it before it grows by what
/// the text says: a key has to answer.
const WIDEN_PATIENCE: std::time::Duration = std::time::Duration::from_millis(200);

/// What a save asks for before it writes, in order: what changes the text, and
/// then what lays the result out.
const BEFORE_A_SAVE: [Ask; 4] = [Ask::FixAll, Ask::OrganizeImports, Ask::BeforeSave, Ask::Format];

/// One of those, and the server it is asked of: none for the layout, which finds
/// its own.
pub(super) type Step = (Ask, Option<Key>);

/// One edit a file: what is said of it more than once was all worked out from
/// the same text. Not across a file being moved or deleted in between. What goes
/// in a file made here is part of making it.
pub(super) fn gathered(fixes: Vec<Fix>) -> Vec<Fix> {
    let mut out: Vec<Fix> = Vec::with_capacity(fixes.len());
    // Where in `out` each file edited since the last of those is.
    let mut places: HashMap<PathBuf, usize> = HashMap::new();
    for fix in fixes {
        let (path, version, edits) = match fix {
            Fix::Edit { path, version, edits } => (path, version, edits),
            Fix::Create { ref path, .. } => {
                places.insert(path.clone(), out.len());
                out.push(fix);
                continue;
            }
            Fix::Moved { .. } | Fix::Delete(_) => {
                places.clear();
                out.push(fix);
                continue;
            }
        };
        if let Some(Fix::Create { edits: written, .. }) = places.get(&path).and_then(|at| out.get_mut(*at)) {
            written.extend(edits);
            continue;
        }
        if let Some(Fix::Edit { version: known, edits: before, .. }) = places.get(&path).and_then(|at| out.get_mut(*at))
            && (known.is_none() || version.is_none() || *known == version)
        {
            *known = known.or(version);
            before.extend(edits);
            continue;
        }
        places.insert(path.clone(), out.len());
        out.push(Fix::Edit { path, version, edits });
    }
    out
}

/// What is asked of a block of code in a file of another language: what is about
/// one place in it. The rest is about a whole file, which is its own server's.
fn asked_of_a_block(kind: Ask) -> bool {
    matches!(
        kind,
        Ask::Hover
            | Ask::Definition
            | Ask::TypeDefinition
            | Ask::Implementation
            | Ask::Declaration
            | Ask::References
            | Ask::Occurrences
            | Ask::Complete
            | Ask::Signature
            | Ask::Naming
            | Ask::Rename
            | Ask::Actions
    )
}

/// What the status line says until the answer comes.
fn waiting_for(kind: Ask) -> String {
    format!("{}…", kind.label())
}

impl AppState {
    /// The block of code at a place of a file, where there is a server for what
    /// it is written in.
    fn block_at(&self, doc: &Document, pos: usize) -> Option<crate::syntax::embed::Block> {
        if !crate::syntax::embed::is_host(doc.spoken()) || doc.path.is_none() {
            return None;
        }
        crate::syntax::embed::block_in(doc.spoken(), &doc.text, doc.line_of(pos))
            .filter(|block| block.language != doc.spoken() && self.servers.serves(block.language))
            // A page's own server answers for its scripts too, if with less.
            .filter(|block| doc.spoken() != Language::Html || !self.is_missing(block.language))
    }

    /// Whether the server of a language was looked for and is not installed.
    fn is_missing(&self, language: Language) -> bool {
        let Some((main, _)) = self.servers.key(language, None) else { return true };
        self.lsp.iter().any(|((id, _), status)| *id == main && matches!(status, LspStatus::NotInstalled { .. }))
    }

    /// The block the caret of a view is in, and its server: only the main one,
    /// since a linter has no file there to read its rules for. The primary
    /// caret, as with every question.
    pub(super) fn block_under(&self, view: TabId) -> Option<(crate::syntax::embed::Block, Key)> {
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let block = self.block_at(doc, editor.cursor())?;
        let root = self.query_root(editor.doc, doc.path.as_deref()?, block.language);
        let by = self.servers.key(block.language, root)?;
        Some((block, by))
    }

    /// What the servers asked about the caret can be asked.
    fn able_here(&self, view: TabId) -> Option<Arc<Abilities>> {
        match self.block_under(view) {
            Some((_, by)) => self.able.get(&by).cloned(),
            None => self.able(view),
        }
    }

    /// The file whose block of code a server knows by this name.
    fn host_of(&self, path: &Path) -> Option<DocId> {
        let id = self.doc_by_path(&path.with_extension(""))?;
        self.docs.get(id).filter(|doc| doc.embedded_path().as_deref() == Some(path)).map(|_| id)
    }

    /// Whether this is what a block of code in an open file is called at its
    /// server, or was: what is said of it may come after it is taken back.
    fn is_of_a_host(&self, path: &Path) -> bool {
        self.doc_by_path(&path.with_extension("")).and_then(|id| self.docs.get(id)).is_some_and(|doc| doc.hosts(Language::from_path(path)))
    }

    /// The buffer a server's word for a file is about.
    fn doc_named(&self, path: &Path) -> Option<DocId> {
        self.doc_by_path(path).or_else(|| self.host_of(path))
    }

    /// The file a path is a block of code in, and which block.
    fn host(&self, path: &Path) -> Option<(PathBuf, &document::Embedded)> {
        let doc = self.docs.get(self.host_of(path)?)?;
        Some((doc.path.clone()?, doc.embedded.as_ref()?))
    }

    /// Changes to blocks of code, as changes to the files they are in.
    pub(super) fn made_in_hosts(&self, mut fixes: Vec<Fix>) -> Vec<Fix> {
        for fix in &mut fixes {
            if let Fix::Edit { path, version, edits } = fix
                && let Some((own, block)) = self.host(path)
            {
                *edits = std::mem::take(edits).into_iter().map(|edit| block.within(edit)).collect();
                (*path, *version) = (own, None);
            }
        }
        fixes
    }

    /// An answer about a block of code, as one about the file it is in.
    fn out_of_block(&self, ask: &PendingAsk, mut reply: LspReply) -> LspReply {
        // What is still being followed is asked on where it was answered.
        let followed = ask.chase.is_some() || ask.hovered.is_some();
        let named = |loc: &mut crate::workers::lsp::Loc| {
            if let Some((path, _)) = self.host(&loc.path) {
                loc.path = path;
            }
        };
        let hold = |edits: &mut Vec<(crate::workers::lsp::Span, String)>| {
            if let Some((_, block)) = ask.asked.as_ref().and_then(|asked| self.host(&asked.path)) {
                *edits = std::mem::take(edits).into_iter().map(|edit| block.within(edit)).collect();
            }
        };
        match &mut reply {
            LspReply::Locations(places) if !followed => places.iter_mut().for_each(named),
            LspReply::Related(related) => related.iter_mut().for_each(|declared| named(&mut declared.loc)),
            LspReply::Completions { items, .. } => items.iter_mut().for_each(|item| hold(&mut item.extra)),
            LspReply::Resolved(edits) => hold(edits),
            LspReply::Edits(fixes) | LspReply::EditsThen(fixes) => *fixes = self.made_in_hosts(std::mem::take(fixes)),
            LspReply::EditsTo(fixes, stop) => {
                *fixes = self.made_in_hosts(std::mem::take(fixes));
                if let Some((own, block)) = self.host(&stop.path) {
                    (stop.span, stop.text) = block.within((stop.span, std::mem::take(&mut stop.text)));
                    stop.path = own;
                }
            }
            _ => {}
        }
        reply
    }

    /// What the servers a document is announced to can be asked unasked.
    pub(super) fn able_of(&self, doc: &Document) -> Option<Arc<Abilities>> {
        Abilities::of_all(doc.servers.iter().filter_map(|by| self.able.get(by)))
    }

    /// The same for a view's.
    pub fn able(&self, view: TabId) -> Option<Arc<Abilities>> {
        self.able_of(self.doc_of(view)?)
    }

    /// Which of these a question is put to: the first that says it answers it,
    /// or that has not said yet, or every one of those where the answers can be
    /// put together. Where none does, the first says why not.
    fn put_to(&self, kind: Ask, mut servers: Vec<Key>) -> Vec<Key> {
        let answers = |by: &Key| self.able.get(by).is_none_or(|able| able.answers.contains(&kind));
        if servers.len() > 1 && servers.iter().any(answers) {
            servers.retain(answers);
        }
        if !ASKED_OF_ALL.contains(&kind) {
            servers.truncate(1);
        }
        servers
    }

    /// How long a question a save waits behind may take.
    fn patience(&self, save: bool) -> Option<std::time::Duration> {
        save.then(|| std::time::Duration::from_millis(self.format_settings.timeout_ms))
    }

    /// What a save does first, in order: each server's part of a step before the
    /// next step.
    fn steps_of_save(&self, view: TabId) -> Vec<Step> {
        let servers = self.doc_of(view).map_or(&[][..], |doc| &doc.servers);
        let of = |kind: Ask, by: &Key| {
            let Some(able) = self.able.get(by) else { return false };
            match kind {
                Ask::FixAll => self.format_settings.fix_on_save && able.fix_all,
                Ask::OrganizeImports => self.format_settings.organize_imports_on_save && able.organize_imports,
                _ => able.before_save,
            }
        };
        BEFORE_A_SAVE
            .into_iter()
            .flat_map(|kind| match kind {
                Ask::Format => vec![(kind, None)],
                _ => servers.iter().filter(|by| of(kind, by)).map(|by| (kind, Some(by.clone()))).collect(),
            })
            .collect()
    }

    /// The next step of a save, `after` one that is over however it ended, and
    /// the write when there is none left.
    pub(super) fn save_on(&mut self, view: TabId, after: Option<Step>, w: &Workers) {
        let steps = self.steps_of_save(view);
        let turn = |kind: Ask| BEFORE_A_SAVE.iter().position(|step| *step == kind);
        let done = after.and_then(|after| {
            // A server gone since is no longer among them.
            let same = steps.iter().position(|step| *step == after);
            same.or_else(|| steps.iter().rposition(|(kind, _)| turn(*kind) <= turn(after.0)))
        });
        let left = done.map_or(0, |at| at + 1);
        if !steps.into_iter().skip(left).any(|step| self.before_a_save(view, step, w)) {
            self.write_now(view, w);
        }
    }

    /// Start one of them, and whether there was anything to start.
    fn before_a_save(&mut self, view: TabId, (step, to): Step, w: &Workers) -> bool {
        let Some(id) = self.views.get(&view).map(|v| v.doc) else { return false };
        if self.docs.get(id).is_none_or(|doc| doc.read_only) {
            return false;
        }
        // The project's own tool first, and the server only where nothing
        // here matches the file: `lay_out_with` is the one place that
        // order is decided, so a save and the Format command cannot come
        // to different answers about the same file.
        if to.is_none() {
            if !self.format_settings.is_on_save(self.syntax_of(id)) {
                return false;
            }
            // Already being laid out, by name: the save is what comes after.
            if let Some(job) = self.formats.values_mut().find(|job| job.doc == id) {
                job.save = true;
                return true;
            }
            return self.lay_out_with(view, true, w);
        }
        let detail = self.ask_detail(view, step, None);
        self.lsp_query(view, Question { auto: true, detail, save: true, to, ..Question::about(step) }, w);
        true
    }

    /// What comes after an answer whose changes are made, or that had none: the
    /// save waiting on it, or the next server the same was asked of.
    fn go_on(&mut self, ask: &PendingAsk, w: &Workers) {
        if ask.save {
            return self.save_on(ask.view, Some(ask.step()), w);
        }
        let mut rest = ask.rest.iter().cloned();
        if let Some(to) = rest.next() {
            let detail = self.ask_detail(ask.view, ask.kind, None);
            self.lsp_query(ask.view, Question { auto: true, detail, to: Some(to), rest: rest.collect(), ..Question::about(ask.kind) }, w);
        }
    }

    /// Ask a server about a view's caret.
    ///
    /// One caret, deliberately, and it is the primary one: a query is about a
    /// single position and its answer is a single window pointing at a single
    /// place. Running it at every caret would open a popup per caret on top of
    /// each other, which is not a more multi-caret feature, only an unusable
    /// one. `primary()` is defined as what the view follows and what gets
    /// reported, and that is exactly what this is.
    ///
    /// The document queried about is not always the one under the pointer:
    /// see [`linked_place`], which is what makes a word inside an answer
    /// something that can be asked about in its turn.
    pub(super) fn lsp_query(&mut self, view: TabId, ask: Question, w: &Workers) {
        let Question { kind, at, auto, detail, save, chase, to, mut rest } = ask;
        // A save waiting on this question has to happen whatever becomes of
        // the question: there is no server, the file is not one, the answer
        // never comes. So every way out of here goes through this.
        let give_up = |state: &mut AppState, w: &Workers| {
            if save {
                state.save_on(view, Some((kind, to.clone())), w);
            }
        };
        let Some(editor) = self.views.get(&view) else {
            give_up(self, w);
            return;
        };
        let doc_id = editor.doc;
        let cursor = at.unwrap_or_else(|| editor.cursor());
        let Some(doc) = self.docs.get(doc_id) else {
            give_up(self, w);
            return;
        };
        let pos = cursor.min(doc.len_chars());
        let version = doc.version;
        let block = asked_of_a_block(kind).then(|| self.block_at(doc, pos)).flatten();
        // Which file, and where in it, the question is about. A document with
        // a file of its own answers for itself.
        //
        // A composed one — a hover reply — has none, and used to answer "no
        // file" to a word in it. But a server names the things it talks about
        // by linking them, so the word under the pointer usually carries the
        // declaration it came from: a real position in a real file, which is
        // exactly what a query needs. A word in composed text that links
        // nowhere still has nothing to ask about, and says so.
        let place = match doc.path.clone() {
            Some(path) => {
                let (line, character) = doc.lsp_position(pos);
                Some((path, block.as_ref().map_or(doc.spoken(), |block| block.language), line, character))
            }
            None => linked_place(doc, pos),
        };
        // Which server to ask is not known until its project is. A save does
        // not wait for that, no more than for a server that is starting.
        if let Some((path, language, ..)) = &place
            && self.servers.serves(*language)
            && self.asked_of(doc_id, path, *language).is_none()
            && !self.project_known(path, *language, w)
        {
            if save {
                return give_up(self, w);
            }
            self.unasked.retain(|unasked| unasked.view != view || unasked.question.kind != kind);
            let question = Question { kind, at: Some(pos), auto, detail, save, chase, to, rest };
            self.unasked.push(Unasked { path: path.clone(), language: *language, view, version, question });
            return;
        }
        let (path, language, line, character, servers) = match self.askable(doc_id, place) {
            Ok(askable) => askable,
            Err(why) => {
                give_up(self, w);
                return self.refuse(why, kind, view, doc_id, pos, at.is_some(), auto, save, w);
            }
        };
        // Asked by nobody, it is no reason to start again what did not start:
        // coming back to the file or the window is, and so is a person asking.
        if (auto || save || is_unasked(kind)) && servers.iter().all(|by| matches!(self.lsp_status(by), LspStatus::Failed(_))) {
            give_up(self, w);
            return self.refuse(Refusal::Failed, kind, view, doc_id, pos, at.is_some(), auto, save, w);
        }

        let mut servers = match &to {
            Some(to) => vec![to.clone()],
            None => self.put_to(kind, servers),
        };
        // Nothing to wait for: it answers no question before it has started,
        // and a save must not take as long as that.
        if save && servers.iter().any(|by| matches!(self.lsp_status(by), LspStatus::Starting(_))) {
            return give_up(self, w);
        }
        // A question about a file the server was never told about is a
        // question about whatever is on disk, or an error. It normally is
        // announced already and this does nothing; after a server crashed it
        // is how the file gets back onto its replacement.
        self.notify_lsp_open(doc_id, w);
        // What changes the file is each one's to change, one after another.
        if kind.only().is_some() && to.is_none() && !save {
            let others = self.docs.get(doc_id).map(|doc| doc.servers.clone()).unwrap_or_default();
            let can = |by: &Key| self.able.get(by).is_some_and(|able| able.answers.contains(&kind));
            rest = others.into_iter().filter(|by| can(by) && !servers.contains(by)).collect();
        }
        let path = match block {
            Some(block) => {
                servers.truncate(1);
                let Some(by) = servers.first().cloned() else { return give_up(self, w) };
                self.tell_embedded(doc_id, block, by, w).unwrap_or(path)
            }
            None => path,
        };

        // The same question, asked again about somewhere else: the pointer has
        // moved off the word, or the caret has. Its answer would be dropped on
        // arrival — but the server is still working on it, and for the servers
        // that hurt, the work *is* the memory. So it is called off rather than
        // merely ignored.
        //
        // Each server is asked for its own part of what is declared.
        let elsewhere = |ask: &PendingAsk| kind == Ask::Named && ask.asked.as_ref().is_some_and(|asked| !servers.contains(&asked.by));
        self.call_off(|_, ask| ask.kind == kind && ask.view == view && !elsewhere(ask), w);

        let footing = match kind {
            Ask::Rename | Ask::Actions | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll | Ask::Lenses => Footing::Texts(self.texts()),
            _ => match detail {
                Detail::Color { rgba, .. } => Footing::Color { asked: rgba, left: None },
                _ => Footing::Alone,
            },
        };
        let narrowed = match &detail {
            Detail::Name(query) if kind == Ask::Symbols => Some(query.clone()),
            _ => None,
        };
        let patience = match kind {
            Ask::Widen => Some(WIDEN_PATIENCE),
            _ => self.patience(save),
        };
        // The server goes with the question, because the answer keeps it: a
        // popup remembers the question it answered, down to which server was
        // asked (see [`popup::Asked`]).
        let round = if servers.len() > 1 { self.next_ask } else { 0 };
        for by in servers {
            let asked = Some(popup::Asked { path: path.clone(), line, character, language, by: by.clone() });
            let request = self.file(PendingAsk {
                footing: footing.clone(),
                auto,
                save,
                chase: chase.clone(),
                asked,
                narrowed: narrowed.clone(),
                round,
                rest: rest.clone(),
                ..PendingAsk::new(kind, view, pos, doc_id, version)
            });
            // A server that never answers must not leave a growing map behind.
            // Only the newest few can still be interesting — and the ones let go
            // of here are let go of at the server too. Never one somebody asked:
            // there is one of a kind per view, and they are waiting for it.
            let is_old = |id: u64, ask: &PendingAsk| ask.auto && id + 32 <= request;
            let undrawn: Vec<(TabId, Ask)> = self.asks.iter().filter(|(id, ask)| is_old(**id, ask) && DRAWN.contains(&ask.kind)).map(|(_, ask)| (ask.view, ask.kind)).collect();
            self.call_off(is_old, w);
            for (view, kind) in undrawn {
                self.ask_later(view, kind);
            }
            w.lsp.query(request, kind, path.clone(), by, line, character, detail.clone(), patience);
        }
        if !auto {
            self.set_status(waiting_for(kind));
        }
    }

    /// Take down that a question is waited for, where that is still what is said.
    fn waited(&mut self, ask: &PendingAsk) {
        let said = waiting_for(ask.kind);
        for window in self.windows.iter_mut().filter(|window| !ask.auto && window.status == said) {
            window.status.clear();
        }
    }

    /// The id the next question goes out under.
    pub(super) fn next_request(&mut self) -> u64 {
        let request = self.next_ask;
        self.next_ask += 1;
        request
    }

    /// Write a question in the book, to be found again by its answer.
    pub(super) fn file(&mut self, ask: PendingAsk) -> u64 {
        let request = self.next_request();
        self.asks.insert(request, ask);
        request
    }

    /// Let go of every question like this, here and at the server.
    ///
    /// One may have had a save waiting on it, which has to happen now, or a
    /// Ctrl+S has quietly done nothing.
    pub(super) fn call_off(&mut self, like: impl Fn(u64, &PendingAsk) -> bool, w: &Workers) {
        let off: Vec<(u64, PendingAsk)> = self.asks.extract_if(|id, ask| like(*id, ask)).collect();
        for (id, ask) in off {
            self.waited(&ask);
            self.save_anyway(&ask, w);
            w.lsp.cancel(id);
        }
    }

    /// Where a question may go — the file, the position, and the servers there are
    /// to ask — or why it cannot go anywhere.
    pub(super) fn askable(
        &self,
        doc: DocId,
        place: Option<(PathBuf, Language, usize, usize)>,
    ) -> Result<(PathBuf, Language, usize, usize, Vec<Key>), Refusal> {
        let Some((path, language, line, character)) = place else {
            return Err(Refusal::NoFile);
        };
        if !self.servers.serves(language) {
            return Err(Refusal::NoServer(language));
        }
        let own_file = self.docs.get(doc).filter(|d| d.path.is_some());
        if own_file.is_some_and(|d| self.lsp_settings.is_generated(&d.text)) {
            return Err(Refusal::Generated);
        }
        let all = self.query_servers(doc, &path, language);
        let there = |by: &&Key| !matches!(self.lsp_status(by), LspStatus::NotInstalled { .. } | LspStatus::Stopped);
        let mut servers: Vec<Key> = all.iter().filter(there).cloned().collect();
        if servers.is_empty() {
            return Err(match all.first().map(|by| self.lsp_status(by)) {
                Some(LspStatus::Stopped) => Refusal::Stopped,
                Some(_) => Refusal::NotInstalled,
                None => Refusal::NoServer(language),
            });
        }
        // One that failed is only asked where nobody else can be.
        let works = |by: &Key| !matches!(self.lsp_status(by), LspStatus::Failed(_));
        if servers.iter().any(works) {
            servers.retain(works);
        }
        Ok((path, language, line, character, servers))
    }

    /// Answer a question no server can be asked, as [`Refusal::response`] says.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    pub(super) fn refuse(
        &mut self,
        why: Refusal,
        kind: Ask,
        view: TabId,
        doc: DocId,
        pos: usize,
        pointed: bool,
        auto: bool,
        save: bool,
        w: &Workers,
    ) {
        match why.response(kind, auto, save) {
            // The caret is in a word nobody can be asked about, and saying so
            // with nothing is what stops the clock asking again about the same
            // word for as long as it rests there. A signature and a formatting
            // question leave nothing on the screen to take back.
            Response::Clear => match kind {
                Ask::Complete => self.close_completions_of(view, w),
                Ask::Occurrences => self.mark_occurrences(view, doc, pos, Vec::new()),
                _ => {}
            },
            Response::Redirect => {
                // A word in an answer that links nowhere is not nothing to ask
                // about: the answer was composed out of a declaration in a real
                // file, and `chase_word` goes and finds out where.
                if kind == Ask::Hover && self.chase_word(kind, view, pos, auto, w) {
                    return;
                }
                // A question asked *of an answer*: about the word pointed at in
                // it, else about the thing the answer is about, which is the
                // row of asks under a hover. Only the questions about
                // a symbol — completing or renaming in a read-only popup is not one.
                let about_a_symbol = matches!(
                    kind,
                    Ask::Definition
                        | Ask::TypeDefinition
                        | Ask::Implementation
                        | Ask::Declaration
                        | Ask::References
                        | Ask::Callers
                        | Ask::Callees
                        | Ask::Supertypes
                        | Ask::Subtypes
                );
                if about_a_symbol && pointed && self.chase_word(kind, view, pos, auto, w) {
                    return;
                }
                if about_a_symbol && let Some(at) = self.popup_asked(view) {
                    let about = Asking { view, anchor: pos, doc, chase: None };
                    self.ask_at(kind, at, about, auto, w);
                    return;
                }
                self.explain_refusal(&why, view, pos, auto, w);
            }
            Response::Explain => self.explain_refusal(&why, view, pos, auto, w),
        }
    }

    /// What the pointer is on says what it says whether or not a server exists
    /// to add to it, so a squiggle is explained first; only a question asked
    /// out loud gets a sentence on the status line.
    pub(super) fn explain_refusal(&mut self, why: &Refusal, view: TabId, pos: usize, auto: bool, w: &Workers) {
        if !self.complain_at(view, pos, auto, w) && !auto {
            self.set_status(why.sentence());
        }
    }

    /// Chase the word under the pointer in an answer to a position in a real
    /// file. `true` when a question is on its way and the caller is done.
    ///
    /// See [`Chase`] for why this exists at all. It is started here — where a
    /// query has just found that the document it was asked about is composed
    /// text with no file behind it — and only for a hover, which is the one
    /// question a pointer asks.
    pub(super) fn chase_word(&mut self, kind: Ask, view: TabId, at: usize, auto: bool, w: &Workers) -> bool {
        // Only in a server's own answer, and only where the answer remembers
        // the question it answered. A scope name and an install report are
        // text this editor wrote: there is no declaration behind a word in one
        // of those and nothing under it to ask about.
        let Some(from) = self.popup_asked(view) else {
            return false;
        };
        let separators = self.settings_in(view).word_separators.clone();
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return false;
        };
        let Some(doc) = self.docs.get(doc_id) else {
            return false;
        };
        let (start, end) = word_at(&doc.text, at.min(doc.len_chars()), &separators);
        let word = doc.text.slice(start..end).to_string();
        let version = doc.version;
        // A name, not a number and not the punctuation between two of them.
        if !word.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            return false;
        }
        // The same popup asked about a second word: whatever was in flight
        // about the first is an answer nobody is waiting for now, and one that
        // arrived would open a box pointing at the word before it.
        //
        // Only what the *pointer* started — the steps of a chase, and the
        // hover at the end of one. A question somebody asked out loud from
        // this popup (the row of asks under it) is still theirs, and moving
        // the pointer afterwards must not call it off.
        let started = |ask: &PendingAsk| ask.chase.as_ref().is_some_and(|c| c.view == view) || (ask.view == view && ask.kind == Ask::Hover);
        self.call_off(|_, ask| started(ask), w);
        self.chases.retain(|_, c| c.view != view);
        let chase = Chase {
            kind,
            word,
            view,
            anchor: start,
            doc: doc_id,
            version,
            from: from.clone(),
            auto,
            named: false,
        };
        // A page is about a row, and nothing where the row would go declares it.
        if self.page_asked(view).is_some() {
            self.chase_by_name(chase, w);
            return true;
        }
        // Where the answer came from: the same question the popup is an answer
        // to, asked again as a `Definition` — never the word under the
        // pointer, which is a position in text this editor composed.
        self.ask_at(Ask::Definition, from, Asking::step(chase), true, w);
        true
    }

    /// The question a popup is the answer to, if it is an answer at all.
    ///
    /// The one place that reads it, so the rule about which popups have one
    /// lives here: a server's answer does, and what this editor composed
    /// itself does not.
    pub(super) fn popup_asked(&self, view: TabId) -> Option<popup::Asked> {
        self.all_popups()
            .find(|p| p.id == view)
            .filter(|p| p.is_answer())
            .and_then(|p| p.asked.clone())
            .or_else(|| self.page_asked(view))
    }

    /// The same for the page about a row of a completion list: where the row
    /// would go, which says whose server to ask.
    fn page_asked(&self, page: TabId) -> Option<popup::Asked> {
        let list = self.windows.iter().filter_map(|win| win.completion.as_ref()).find(|list| list.pages().any(|id| id == page))?;
        let doc = self.docs.get(list.doc)?;
        self.asked_about(list.doc, list.start().min(doc.len_chars()))
    }

    /// A place of a document, as whoever is asked about it was told of it.
    fn asked_about(&self, id: DocId, pos: usize) -> Option<popup::Asked> {
        let doc = self.docs.get(id)?;
        let (line, character) = doc.lsp_position(pos);
        let told = doc.embedded.as_ref().filter(|told| told.lines.contains(&line) && self.block_at(doc, pos).is_some());
        let (path, language, by) = match told {
            Some(told) => (doc.embedded_path()?, told.language, told.by.clone()),
            None => {
                let path = doc.path.clone()?;
                let by = self.query_servers(id, &path, doc.spoken()).into_iter().next()?;
                (path, doc.spoken(), by)
            }
        };
        Some(popup::Asked { path, line, character, language, by })
    }

    /// Have the server of a block of code know it as it is, and what it knows
    /// it by.
    fn tell_embedded(&mut self, id: DocId, block: crate::syntax::embed::Block, by: Key, w: &Workers) -> Option<PathBuf> {
        if self.docs.get_mut(id)?.tell_embedded(block, by, w) {
            self.sync_lsp_roots(w);
        }
        self.docs.get(id)?.embedded_path()
    }

    /// Whether a popup was opened from a completion's page, however far down.
    pub(super) fn hangs_off_page(&self, view: TabId) -> bool {
        let mut at = view;
        while let Some(popup) = self.all_popups().find(|popup| popup.id == at) {
            at = popup.origin;
        }
        at != view && self.windows.iter().any(|win| win.has_page(at))
    }

    /// Take down what was opened from this window's completion pages: the page
    /// it hung from is not the one on show any more.
    pub(super) fn close_popups_of_pages(&mut self, w: &Workers) {
        let pages: Vec<TabId> = self.win().completion.iter().flat_map(completion::Session::pages).collect();
        for page in pages {
            self.close_popup_of(page, w);
        }
    }

    /// One step of a chase came back. Nothing here is shown: each answer says
    /// where to ask the next question, and the popup is made by the hover at
    /// the end of it.
    pub(super) fn chased(&mut self, ask: PendingAsk, reply: LspReply, w: &Workers) {
        let Some(chase) = ask.chase else { return };
        // The popup this would hang off has gone — the pointer moved on while
        // the server was thinking — or it is showing a different answer now.
        // Either way there is nowhere to put this and nobody waiting for it.
        if !self.views.contains_key(&chase.view) {
            return;
        }
        if self.docs.get(chase.doc).map(|d| d.version) != Some(chase.version) {
            return;
        }
        match (ask.kind, reply) {
            // Where the answer was composed from. The name is written in that
            // declaration, and which column it is in is a read of the file.
            (Ask::Definition, LspReply::Locations(locations)) => {
                match locations.into_iter().next() {
                    Some(loc) => self.locate_word(loc, chase, w),
                    None => self.chase_by_name(chase, w),
                }
            }
            // A word whose own declaration says nothing about it — or a server
            // that would not say where the answer came from. The name may
            // still be something the project declares, which is another
            // question entirely and the last one asked.
            (Ask::Definition, _) => self.chase_by_name(chase, w),
            (Ask::Named, LspReply::Named(named)) => {
                // A query matches loosely: `Element` answers for `DOMElement`
                // too. The one that *is* the word is the answer, and where
                // there is none the chase is simply over.
                let found = named.iter().find(|declared| declared.name == chase.word);
                // `#name` is a private one, whose mark is no part of the word.
                let found = found.or_else(|| named.iter().find(|declared| declared.name.strip_prefix('#') == Some(&chase.word)));
                match found {
                    // Where the declaration starts, which may be an `export`
                    // before the name: a server has nothing to say of that.
                    Some(crate::workers::lsp::Declared { loc, .. }) => self.locate_word(loc.clone(), chase, w),
                    None => self.chase_builtin(chase, w),
                }
            }
            (Ask::Named, LspReply::Empty) => self.chase_builtin(chase, w),
            (Ask::Named, LspReply::Builtins(paths)) if !paths.is_empty() => {
                let word = chase.word.clone();
                let request = self.keep_chase(chase);
                w.fs.declared(request, paths, word);
            }
            _ => self.chase_lost(chase, w),
        }
    }

    /// Ask what is declared under what is typed in this window's project-symbol
    /// palette, if that is what is up: the server of the file it was opened
    /// from, then every other one running. A question in flight for each: what
    /// is typed meanwhile is asked when its answer lands.
    pub(super) fn ask_project_symbols(&mut self, auto: bool, w: &Workers) {
        let Some(palette) = self.win().palette.as_ref() else { return };
        let palette::Kind::ProjectSymbol { view, asked } = &palette.kind else { return };
        let (view, query) = (*view, palette.query().to_string());
        let answered = |by: &Key| asked.iter().any(|answer| answer.by == *by && answer.sent == query);
        let own = self.put_to(Ask::Named, self.served(view)).into_iter().next();
        let can = |by: &Key| self.able.get(by).is_none_or(|able| able.answers.contains(&Ask::Named));
        let running = self.lsp.iter().filter(|(_, status)| matches!(status, LspStatus::Running(_))).map(|(by, _)| by);
        let mut others: Vec<Key> = running.filter(|by| Some(*by) != own.as_ref() && can(by)).cloned().collect();
        others.sort();
        let due = |state: &AppState, by: &Key| !answered(by) && !state.asking_symbols(view, by);
                let others: Vec<Key> = others.into_iter().filter(|by| due(self, by)).collect();
        // With no server of its own, that is only worth saying where nobody
        // else can answer.
        let own_due = own.as_ref().map_or(asked.is_empty() && others.is_empty(), |by| due(self, by));
        let sent = own.iter().filter(|_| own_due).chain(&others).cloned().collect::<Vec<_>>();
        if let Some(palette::Kind::ProjectSymbol { asked, .. }) = self.win_mut().palette.as_mut().map(|p| &mut p.kind) {
            for by in sent {
                match asked.iter_mut().find(|answer| answer.by == by) {
                    Some(answer) => answer.sent = query.clone(),
                    None => asked.push(palette::SymbolsOf { by, sent: query.clone(), declared: Vec::new() }),
                }
            }
        }
        let Some(doc) = self.views.get(&view).map(|view| view.doc) else { return };
        if own_due {
            let question = Question { auto, detail: Detail::Name(query.clone()), ..Question::about(Ask::Named) };
            self.lsp_query(view, question, w);
        }
        for by in others {
            // No place in it: only which server is asked matters.
            let language = self.servers.languages(&by.0).next().unwrap_or_default();
            let sent = popup::Asked { path: by.1.clone().unwrap_or_default(), line: 0, character: 0, language, by };
            let request = self.file_ask(Ask::Named, &sent, Asking { view, anchor: 0, doc, chase: None }, true);
            w.lsp.query(request, Ask::Named, sent.path, sent.by, 0, 0, Detail::Name(query.clone()), None);
        }
    }

    /// Whether a server still owes this view an answer about what it declares.
    fn asking_symbols(&self, view: TabId, by: &Key) -> bool {
        self.asks.values().any(|ask| ask.kind == Ask::Named && ask.view == view && ask.chase.is_none() && ask.by() == Some(by))
    }

    /// One server's answer for the palette that asked, in whichever window
    /// it is up; then the query typed since, if any.
    pub(super) fn project_symbols_answered(&mut self, ask: &PendingAsk, reply: LspReply, w: &Workers) {
        let (found, failed) = match reply {
            LspReply::Named(found) => (found, None),
            LspReply::Failed(err) => (Vec::new(), Some(err)),
            _ => (Vec::new(), None),
        };
        let folders = self.folders();
        let by = ask.by().cloned();
        let still = self.asks.values().any(|other| other.kind == Ask::Named && other.view == ask.view && other.chase.is_none());
        let showing = self.windows.iter_mut().find_map(|win| match win.palette.as_mut() {
            Some(palette) if matches!(palette.kind, palette::Kind::ProjectSymbol { view, .. } if view == ask.view) => Some((win.id, palette)),
            _ => None,
        });
        let Some((window, palette)) = showing else { return };
        let palette::Kind::ProjectSymbol { asked, .. } = &mut palette.kind else { return };
        match (asked.iter_mut().find(|answer| Some(&answer.by) == by.as_ref()), by) {
            (Some(answer), _) => answer.declared = found,
            // Asked before its project was known, it went somewhere else.
            (None, Some(by)) => asked.push(palette::SymbolsOf { by, sent: String::new(), declared: found }),
            (None, None) => {}
        }
        let nothing = asked.iter().all(|answer| answer.declared.is_empty());
        let rows = asked
            .iter()
            .flat_map(|answer| palette::Palette::declared_rows(&answer.declared, &folders, answer.by.1.as_deref()))
            .collect();
        palette.set_rows(rows);
        let was = std::mem::replace(&mut self.window, window);
        // One that cannot say is only news where nobody else could either.
        match failed {
            Some(err) if nothing && !still => self.set_status(format!("{}: {err}", Ask::Named.label())),
            _ if !ask.auto => self.set_status(String::new()),
            _ => {}
        }
        self.ask_project_symbols(true, w);
        self.window = was;
    }

    /// Find the word in the declaration the answer came from, and hover there.
    ///
    /// The file may be one this editor has open, and then the buffer is what
    /// the server was told about and the disk may be a keystroke behind it —
    /// so the rope answers when there is one, and the filesystem worker reads
    /// the window of lines when there is not.
    pub(super) fn locate_word(&mut self, loc: crate::workers::lsp::Loc, chase: Chase, w: &Workers) {
        let open = self.doc_named(&loc.path).and_then(|id| self.docs.get(id));
        if let Some(doc) = open {
            let lines = doc.text.len_lines();
            let from = loc.line.min(lines);
            let run = |from: usize, to: usize| {
                doc.text.slice(doc.text.line_to_char(from)..doc.text.line_to_char(to)).to_string()
            };
            let around = crate::workers::fs::Around {
                above: run(from.saturating_sub(crate::syntax::jsdoc::LINES_ABOVE), from),
                from: run(from, (from + crate::workers::fs::LOCATE_LINES).min(lines)),
            };
            match around.place_of(from, loc.character, &chase.word) {
                Some((line, character)) => self.chase_ends(chase, loc.path, line, character, w),
                None => self.chase_by_name(chase, w),
            }
            return;
        }
        let word = chase.word.clone();
        let request = self.keep_chase(chase);
        w.fs.locate(request, loc.path, loc.line, loc.character, word);
    }

    /// Hold a chase while a file is read for it.
    fn keep_chase(&mut self, chase: Chase) -> u64 {
        let request = self.next_request();
        // A read that never comes back must not leave a growing map behind,
        // and only the newest few can still be about a popup that is up.
        self.chases.retain(|id, _| id + 32 > request);
        self.chases.insert(request, chase);
        request
    }

    /// The project declares nothing by that name, so the language may: a
    /// `Promise`, which no server finds by name.
    fn chase_builtin(&mut self, chase: Chase, w: &Workers) {
        let from = self.addressed(chase.from.clone(), w);
        let request = self.file_ask(Ask::Named, &from, Asking::step(chase), true);
        w.lsp.query(request, Ask::Named, from.path, from.by, 0, 0, Detail::Builtins, None);
    }

    /// What the project declares under this name, when the declaration the
    /// answer came from did not mention it.
    ///
    /// Asked in the project the answer came out of, and of the server that
    /// answered it: a name in a TypeScript answer is looked for in the
    /// TypeScript project the file belongs to.
    pub(super) fn chase_by_name(&mut self, chase: Chase, w: &Workers) {
        if chase.named {
            return self.chase_lost(chase, w);
        }
        let chase = Chase { named: true, ..chase };
        let word = chase.word.clone();
        let from = chase.from.clone();
        if !self.servers.serves(from.language) {
            return;
        }
        let request = self.file_ask(Ask::Named, &from, Asking::step(chase), true);
        // No position: the question is about a word, and the file is only
        // there to say whose server is being asked.
        w.lsp.query(
            request,
            Ask::Named,
            from.path,
            from.by,
            0,
            0,
            Detail::Name(word),
            None,
        );
    }

    /// The end of a chase: what was asked, where the word turned out to be
    /// written. A hover hangs off the word in the popup that was pointed at.
    ///
    /// The server is the one the answer came from unless this editor has the
    /// file open, which [`AppState::ask_at`] decides; the position is the
    /// one just found, and the popup it opens remembers it — which is what
    /// makes the popup after *that* one possible.
    pub(super) fn chase_ends(
        &mut self,
        chase: Chase,
        path: PathBuf,
        line: usize,
        character: usize,
        w: &Workers,
    ) {
        let at = popup::Asked {
            path,
            line,
            character,
            language: chase.from.language,
            by: chase.from.by.clone(),
        };
        // Not a step: its answer is the popup, and sending it round the chase
        // again would be an answer nothing recognises.
        self.ask_at(chase.kind, at, Asking::last(&chase), chase.auto, w);
    }

    /// Nothing under that name anywhere. The pointer asked for a hover, so
    /// nothing is said about it; what was asked out loud is asked of what the
    /// answer is about.
    fn chase_lost(&mut self, chase: Chase, w: &Workers) {
        if chase.kind != Ask::Hover {
            self.ask_at(chase.kind, chase.from.clone(), Asking::last(&chase), chase.auto, w);
        }
    }

    /// Ask about a position in a file with no view at it.
    ///
    /// The one road to a server that does not go through
    /// [`AppState::lsp_query`], and it exists because that one starts from a
    /// view: this starts from a *place*, found by asking rather than by
    /// pointing. It is how a chase takes its steps, and how the row of asks
    /// under an answer works when the answer hangs off another answer.
    ///
    /// Which server it goes to is not a question about the file's name. A
    /// `.d.ts` named by a JavaScript project's server belongs to that server:
    /// keying the question off the extension instead started a second server,
    /// which had never been told the file exists and answered nothing at all —
    /// silently, because the pointer asked. So it is the document's own server
    /// where this editor has the file open, since that is the conversation the
    /// file is already part of, and the asking server's where it does not.
    pub(super) fn ask_at(
        &mut self,
        kind: Ask,
        at: popup::Asked,
        about: Asking,
        auto: bool,
        w: &Workers,
    ) {
        // What actually went out, which is what an answer to it remembers: the
        // server that answered is part of the question, not something to be
        // worked out again from the path a level further down.
        let sent = self.addressed(at, w);
        if !self.servers.serves(sent.language) {
            return;
        }
        let sent = self.answered_by(kind, sent);
        let request = self.file_ask(kind, &sent, about, auto);
        w.lsp.query(request, kind, sent.path, sent.by, sent.line, sent.character, Detail::None, None);
    }

    /// A place, with the server that is asked about it: the one that has been
    /// told of the file, where it is open.
    fn addressed(&mut self, at: popup::Asked, w: &Workers) -> popup::Asked {
        let target = self.doc_by_path(&at.path);
        if let Some(doc) = target {
            self.notify_lsp_open(doc, w);
        }
        // One of those it was told to, the one whose answer this is before any.
        let announced = target.and_then(|doc| self.docs.get(doc)).filter(|doc| doc.lsp_open() && !doc.is_served_by(&at.by));
        let (language, by) = announced.and_then(|doc| Some((doc.spoken(), doc.servers.first()?.clone()))).unwrap_or((at.language, at.by));
        popup::Asked { language, by, ..at }
    }

    /// The same, put to another of the file's servers where that one says it
    /// does not answer this.
    fn answered_by(&self, kind: Ask, at: popup::Asked) -> popup::Asked {
        if self.able.get(&at.by).is_none_or(|able| able.answers.contains(&kind)) {
            return at;
        }
        let servers = self.doc_by_path(&at.path).and_then(|doc| self.docs.get(doc)).map(|doc| doc.servers.clone()).unwrap_or_default();
        let can = |by: &Key| self.able.get(by).is_some_and(|able| able.answers.contains(&kind));
        match servers.into_iter().find(can) {
            Some(by) => popup::Asked { by, ..at },
            None => at,
        }
    }

    /// File a question about a place rather than about a view, and say which
    /// id it went out under.
    ///
    /// The version guard is the *answer's* — composed text, which nothing
    /// edits — because the file this is about may not be open at all and there
    /// is no rope to have a version of. What it really guards is the popup:
    /// one that has been replaced is one this answer is no longer about.
    pub(super) fn file_ask(&mut self, kind: Ask, sent: &popup::Asked, about: Asking, auto: bool) -> u64 {
        let Asking { view, anchor, doc, chase } = about;
        let version = self.docs.get(doc).map(|d| d.version).unwrap_or_default();
        let asked = Some(sent.clone());
        self.file(PendingAsk { auto, chase, asked, ..PendingAsk::new(kind, view, anchor, doc, version) })
    }

    /// What a server said, if it is still about the text that was asked about.
    pub(super) fn lsp_reply(&mut self, request: u64, reply: LspReply, w: &Workers) {
        if let Some(at) = self.moves.iter().position(|moves| moves.request == request) {
            if let LspReply::Edits(fixes) = reply {
                self.moves[at].fixes.extend(fixes);
                self.offer_to_follow(at, w);
            }
            return;
        }
        let Some(mut ask) = self.asks.remove(&request) else {
            return;
        };
        self.waited(&ask);
        // It has done what it was asked to, which is looked at from here on.
        drop(ask.quiet.take());
        let reply = self.out_of_block(&ask, reply);
        // About the text before the name went in, which has moved on by design.
        if ask.kind == Ask::Resolve {
            return self.complete_the_rest(&ask, reply, w);
        }
        if ask.kind == Ask::Describe {
            return self.completion_described(&ask, reply, w);
        }
        // Lazy, never stale: an answer describing text that has since been
        // edited is dropped rather than shown against the text that is there.
        // A save waiting behind it still happens — the point of the save is
        // the text, and the formatting was the part that could be missed.
        if self.docs.get(ask.doc).map(|d| d.version) != Some(ask.version) {
            // Changed by the very command this save was waiting for.
            if ask.save && matches!(reply, LspReply::Done) && self.views.contains_key(&ask.view) {
                return self.save_on(ask.view, Some(ask.step()), w);
            }
            self.save_anyway(&ask, w);
            // Changed by what was asked for, where that was a command.
            if !ask.auto && !ask.save && !matches!(reply, LspReply::Done) {
                self.set_status(format!("the text changed while the {} was coming: ask again", ask.kind.label()));
            }
            return;
        }
        if !self.views.contains_key(&ask.view) {
            // Closed while it was being laid out, with another view of it
            // still up: the save was asked for all the same.
            self.save_anyway(&ask, w);
            return;
        }
        // Nothing from one of several is no answer yet, nor any after another
        // had something.
        if matches!(reply, LspReply::Empty | LspReply::Failed(_)) && self.others_answer(&ask) {
            return;
        }
        // More about an answer that is being held.
        if let Some(held) = ask.hovered.take() {
            return match reply {
                LspReply::Hover(markdown) if !unresolved(&markdown) => self.look_for_comment(ask, markdown, w),
                LspReply::Locations(places) if unresolved(&held) => self.hover_type(ask, held, places, w),
                reply => self.read_comment(ask, held, reply, w),
            };
        }
        // A step of a chase is not an answer to show: it says where to ask the
        // next question, and only the hover at the end of it becomes a popup.
        if ask.chase.is_some() {
            return self.chased(ask, reply, w);
        }
        // Only an outline asks for these unasked: its rows, not a palette.
        if ask.kind == Ask::Symbols && ask.auto {
            let symbols = match reply {
                LspReply::Symbols(symbols) => symbols,
                _ => Vec::new(),
            };
            return self.fill_outline(ask.doc, symbols);
        }
        // Outside a chase, only the project-symbol palette asks for names.
        if ask.kind == Ask::Named {
            return self.project_symbols_answered(&ask, reply, w);
        }
        // Typed further into while the answer was coming: what is not the whole
        // list for the shorter name says nothing about the longer one.
        let whole = matches!(&reply, LspReply::Completions { items, incomplete: false, .. } if !items.is_empty());
        if ask.kind == Ask::Complete && !whole && self.typed_past(&ask) {
            if self.views.get(&ask.view).is_some_and(|view| view.cursor() == ask.anchor) {
                self.lsp_query(ask.view, Question { auto: true, ..Question::about(Ask::Complete) }, w);
            }
            return;
        }
        // A list opens where it was asked for, whichever window is in front.
        if matches!(reply, LspReply::Locations(_) | LspReply::Related(_) | LspReply::Symbols(_) | LspReply::Actions(_))
            && let Some(window) = self.window_of_view(ask.view)
        {
            self.window = window;
        }
        if matches!(reply, LspReply::Hints(_) | LspReply::Tokens(_) | LspReply::Blocks(_) | LspReply::Colors(_))
            && let Some(view) = self.views.get_mut(&ask.view)
        {
            view.decorated.answered(ask.kind);
        }
        // Nothing to turn to after all: the arrows that asked go.
        if ask.kind == Ask::Signature
            && matches!(reply, LspReply::Empty | LspReply::Failed(_))
            && let Some((window, index)) = self.popup_at(|popup| popup.origin == ask.view)
            && let Some(popup) = self.windows.iter_mut().find(|win| win.id == window).and_then(|win| win.popups.get_mut(index))
        {
            popup.overloads.take_if(|others| matches!(others, Others::Unread { .. }));
        }
        match reply {
            LspReply::Hover(markdown) => self.look_for_comment(ask, markdown, w),
            LspReply::Locations(locations) => match locations.as_slice() {
                // One place is not a list to choose from; go there.
                [loc] => self.apply(
                    Action::RevealLocation {
                        path: loc.path.clone(),
                        line: loc.line,
                        col: loc.character,
                        utf16: true,
                        // The server that answered. Where it sent us may be a
                        // dependency under no folder on the sidebar, and this
                        // is the only thing that knows about that file.
                        from: ask.root(),
                    },
                    w,
                ),
                // Several places is a list to pick from, and a list to pick
                // from is the palette — whichever question was asked. Where a
                // name is used, what implements it and what its type is are
                // the same answer in different words: rows carrying a path and
                // a line, which the query narrows and Enter goes to. A second
                // widget listing them would be a second way to read one kind
                // of answer, with the query missing from it.
                _ => {
                    // Shortened against the folder each one is actually in,
                    // which is the deepest of the ones on show that holds it —
                    // not the window's own, which for a file in another folder
                    // in the sidebar shortened nothing at all.
                    let folders = self.folders();
                    let from = ask.root();
                    self.win_mut().palette =
                        Some(palette::Palette::locations(&locations, &folders, from.as_deref()));
                }
            },
            // The same, each with the name of what is there.
            LspReply::Related(related) => {
                let folders = self.folders();
                let from = ask.root();
                self.win_mut().palette = Some(palette::Palette::related(&related, &folders, from.as_deref()));
            }
            LspReply::Link(target) => match (crate::state::paths::file_uri(&target), crate::state::paths::is_url(&target)) {
                (Some(spec), _) => {
                    let bases = self.link_bases(ask.view);
                    w.fs.resolve(vec![vec![spec]], bases, self.import_extensions(ask.view));
                }
                (None, true) => crate::workers::os::open_url(&w.actions, target),
                (None, false) => self.set_status(format!("nothing here opens {target}")),
            },
            // The list of what this file declares, which is a list to pick from
            // and therefore the palette — never a second widget that looks like
            // it. It opens on the symbol the caret is inside, so the chord
            // alone already says where you are.
            LspReply::Symbols(symbols) => {
                let path = self.docs.get(ask.doc).and_then(|d| d.path.clone());
                let caret = self
                    .docs
                    .get(ask.doc)
                    .map(|d| d.lsp_position(ask.anchor.min(d.len_chars())));
                if let (Some(path), Some(caret)) = (path, caret) {
                    let mut palette = palette::Palette::symbols(path, &symbols, caret);
                    if let Some(query) = ask.narrowed.take() {
                        palette.set_query(query);
                    }
                    self.win_mut().palette = Some(palette);
                }
            }
            // Nothing but a chase ever asks the project for a name, and a
            // chase is answered above. One that lands here belongs to a
            // question that has since been let go of.
            LspReply::Named(_) | LspReply::Builtins(_) => {}
            LspReply::Completions { items, incomplete, commits } => {
                self.open_completions(request, &ask, items, incomplete, commits, w)
            }
            // What the server says is the name here: the field opens on it,
            // over the run the server named rather than over this editor's
            // idea of a word.
            LspReply::Naming { span, placeholder } => self.open_rename(&ask, span, placeholder),
            LspReply::Actions(offers) => {
                // Asked for one kind, which some servers answer with others.
                let only = ask.kind.only().map(|only| {
                    let wanted = |kind: &str| kind.strip_prefix(only).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
                    offers.iter().position(|offer| wanted(&offer.kind) && offer.disabled.is_none())
                });
                let none = offers.iter().all(|offer| offer.disabled.is_some());
                if none && self.others_answer(&ask) {
                    return;
                }
                let added = ask.round != 0 && self.offered.iter().any(|before| before.round == ask.round);
                if !added {
                    self.offered.clear();
                }
                self.offered.push(Offered { answer: request, round: ask.round, footing: ask.footing.clone(), asked: ask.asked.clone(), offers });
                match only {
                    Some(Some(index)) => self.invoke(ask.view, request, index, false, &ask, w),
                    Some(None) if ask.save || !ask.rest.is_empty() => self.go_on(&ask, w),
                    Some(None) => self.nothing_to_say(&ask),
                    None if none => self.nothing_to_say(&ask),
                    None => self.list_offers(ask.view, added),
                }
            }
            LspReply::Signature(calls) => self.open_signature(&ask, calls, w),
            // A rename's answer, a formatter's, or a fix's: all three are a
            // list of changes to make, and there is one place that makes them.
            // About this file and no other, and nobody asked for it by name:
            // there is nothing to say about it.
            LspReply::Edits(fixes) if matches!(ask.kind, Ask::Typed | Ask::BeforeSave) => {
                for fix in &fixes {
                    if let Fix::Edit { edits, .. } = fix {
                        self.apply_lsp_edits(ask.doc, edits, w);
                    }
                }
                self.go_on(&ask, w);
            }
            LspReply::Edits(fixes) if ask.kind == Ask::Format && self.lay_out_narrowly(&ask, &fixes, w) => {}
            LspReply::Edits(mut fixes) => {
                // Saved under another name since: the buffer was asked about,
                // and the old file is not it any more.
                let now = self.docs.get(ask.doc).and_then(|doc| doc.path.clone());
                if let (Some(asked), Some(now)) = (&ask.asked, now) {
                    for fix in &mut fixes {
                        if let Fix::Edit { path, .. } = fix
                            && *path == asked.path
                        {
                            *path = now.clone();
                        }
                    }
                }
                self.apply_fixes(fixes, &ask.footing, w);
                self.go_on(&ask, w);
            }
            LspReply::EditsTo(fixes, stop) => {
                let run = self.run_of_stop(&ask, &fixes, &stop);
                if self.apply_fixes(fixes, &ask.footing, w)
                    && let Some((start, end)) = run
                    && let Some(view) = self.views.get_mut(&ask.view)
                {
                    // One caret: what was made has one name, which is typed next.
                    view.set_carets(vec![Caret { anchor: start, cursor: end, goal_col: None, primary: true }]);
                    if stop.named {
                        self.lsp_query(ask.view, Question { at: Some(start), ..Question::about(Ask::Naming) }, w);
                    }
                }
            }
            LspReply::EditsThen(fixes) => {
                let made = self.apply_fixes(fixes, &ask.footing, w);
                match ask.footing {
                    Footing::Offer { answer, index, .. } if made => {
                        self.invoke(ask.view, answer, index, true, &ask, w)
                    }
                    _ => self.go_on(&ask, w),
                }
            }
            LspReply::Hints(hints) => self.keep_hints(&ask, hints),
            LspReply::AskAgain => self.ask_later(ask.view, ask.kind),
            LspReply::Tokens(tokens) => self.keep_tokens(&ask, tokens),
            LspReply::Blocks(blocks) => {
                if let Some(doc) = self.docs.get_mut(ask.doc) {
                    let last = doc.text.len_lines() - 1;
                    doc.blocks = blocks.into_iter().map(|(head, end)| (head, end.min(last))).filter(|(head, end)| end > head).collect();
                }
            }
            LspReply::Colors(colors) => {
                if let Some(doc) = self.docs.get_mut(ask.doc) {
                    let tint = |(span, rgba): (crate::workers::lsp::Span, [u8; 4])| document::Tint {
                        start: doc.char_of_lsp(span.line, span.character),
                        end: doc.char_of_lsp(span.end_line, span.end_character),
                        rgba,
                    };
                    doc.tints = colors.into_iter().map(tint).collect();
                }
            }
            // The caret went somewhere else while it was coming.
            _ if ask.kind == Ask::Widen && self.views.get(&ask.view).is_none_or(|view| view.cursor() != ask.anchor) => {}
            LspReply::Holding(spans) => self.widen(ask.view, spans),
            // It has nothing to add, or no time to say so: the text answers.
            LspReply::Empty | LspReply::Failed(_) if ask.kind == Ask::Widen => self.widen(ask.view, Vec::new()),
            // A step of a save that came to nothing is over all the same.
            LspReply::Empty | LspReply::Done if ask.save || !ask.rest.is_empty() => self.go_on(&ask, w),
            // Nothing to lay out where a key was pressed.
            LspReply::Empty if ask.kind == Ask::Typed => {}
            // Asked by an accepted completion, and answered above.
            LspReply::Resolved(_) | LspReply::Described(_) => {}
            LspReply::Spelled(ways) => {
                if let Footing::Color { asked, left } = ask.footing {
                    self.color_spelled(ask.view, asked, left, &ways, w);
                }
            }
            // The text stays as it is, and the wheel says otherwise.
            LspReply::Empty | LspReply::Failed(_) if ask.kind == Ask::Spell => {
                self.set_status("the language server cannot write that color here")
            }
            // The server did it on its own side. What it changed, if anything,
            // arrives separately as an edit to apply.
            LspReply::Done => self.set_status("done"),
            // Nothing to type: the list simply does not open, and the
            // keystroke that asked for it stays what it was. Never the status
            // line — a message every time a word has no completions is the
            // status line reporting on typing.
            LspReply::Empty | LspReply::Failed(_) if ask.kind == Ask::Complete => {
                self.close_completions_of(ask.view, w)
            }
            // Where else this name is used, under the name. Not a popup, not a
            // list, not the status line: it is drawn, and the only thing that
            // happens here is that the view is told where.
            LspReply::Ranges(spans) => self.mark_occurrences(ask.view, ask.doc, ask.anchor, spans),
            // Nothing to underline — the caret is in a word the server does not
            // think is a symbol, or in one it will not answer about. Kept as an
            // empty answer rather than no answer, or the same word would be
            // asked about again every time the clock came round.
            LspReply::Empty | LspReply::Failed(_) if ask.kind == Ask::Occurrences => {
                self.mark_occurrences(ask.view, ask.doc, ask.anchor, Vec::new())
            }
            // It renames, and leaves what the name is to this editor's idea of
            // a word. One that refuses says so now, before a name is typed.
            LspReply::Empty if ask.kind == Ask::Naming => {
                self.open_rename_on_word(&ask)
            }
            // A file with nothing to lay out differently is a file already
            // laid out, and saying so on every save would be the status line
            // reporting on Ctrl+S.
            LspReply::Empty if ask.kind == Ask::Format => self.set_status("already laid out that way"),
            // The one question nobody asked out loud that opens a box: there
            // is nothing to say about the call the caret is in, so nothing is
            // said — never the status line, which would report on typing.
            // A box about a call the caret has left goes, though.
            LspReply::Empty if ask.kind == Ask::Signature && ask.auto => {
                if self.box_showing(ask.view) {
                    self.close_popup_of(ask.view, w);
                }
            }
            LspReply::Failed(_) if ask.kind == Ask::Signature && ask.auto => {}
            // A server with nothing to say about a word is not the end of it:
            // the word may be under a squiggle, and that complaint is the
            // answer. `open_hover` falls back to the status line when there is
            // no complaint either, which is what this used to do always.
            LspReply::Empty if ask.kind == Ask::Hover => self.open_hover(ask, String::new(), None, w),
            // No name here, but there may be a link: an include, a `$ref`.
            LspReply::Empty if ask.kind == Ask::Definition && !ask.auto && self.docs.get(ask.doc).is_some_and(|doc| doc.path.is_some()) => {
                let Some((line, character)) = self.docs.get(ask.doc).map(|doc| doc.lsp_position(ask.anchor)) else { return };
                let detail = Detail::At { line, character };
                self.lsp_query(ask.view, Question { at: Some(ask.anchor), detail, ..Question::about(Ask::Link) }, w);
            }
            // The definition is what was asked for, and there was none.
            LspReply::Failed(_) if ask.kind == Ask::Link => self.nothing_to_say(&ask),
            LspReply::Empty => self.nothing_to_say(&ask),
            LspReply::Failed(err) => {
                if ask.kind == Ask::Hover && self.complain_at(ask.view, ask.anchor, ask.auto, w) {
                    return;
                }
                self.go_on(&ask, w);
                // The pointer asked, so nobody is waiting to be told it failed:
                // a server restarted under a resting pointer must not leave
                // the status line saying so.
                if !ask.auto {
                    self.set_status(format!("{}: {err}", ask.kind.label()))
                }
            }
        }
    }

    /// Whether the other servers asked the same have answered, or still may.
    fn others_answer(&self, ask: &PendingAsk) -> bool {
        let listed = || self.windows.iter().filter_map(|win| win.completion.as_ref()).any(|list| list.round == ask.round);
        let heard = || self.heard.as_ref().is_some_and(|heard| heard.round == ask.round && !heard.parts.is_empty());
        ask.round != 0 && (self.is_still_asked(ask.round) || heard() || self.offered.iter().any(|offered| offered.round == ask.round) || listed())
    }

    /// List what the servers offer to do: in the list that is up, where it was
    /// `added` to, and nowhere once that has been closed.
    fn list_offers(&mut self, view: TabId, added: bool) {
        let name = |offered: &Offered| offered.asked.as_ref().map_or(String::new(), |asked| self.name_of_server(&asked.by));
        let names: Vec<String> = self.offered.iter().map(name).collect();
        let lists: Vec<palette::OffersOf> = self
            .offered
            .iter()
            .zip(&names)
            .map(|(offered, server)| palette::OffersOf { answer: offered.answer, server, offers: &offered.offers })
            .collect();
        if !added {
            let palette = palette::Palette::actions(view, &lists);
            self.win_mut().palette = Some(palette);
            return;
        }
        let rows = palette::Palette::action_rows(view, &lists);
        if let Some(palette) = self.win_mut().palette.as_mut().filter(|palette| matches!(palette.kind, palette::Kind::Actions)) {
            palette.set_rows(rows);
        }
    }

    /// What a server is called: the one running, or the first to be tried.
    pub fn name_of_server(&self, by: &Key) -> String {
        match self.lsp.get(by) {
            Some(LspStatus::Running(command)) => command.clone(),
            _ => self.servers.best(by).to_string(),
        }
    }

    /// Hold a hover's answer until the server says more, `at` a place. Still a
    /// hover to everything else: what calls one off calls this off.
    fn hold(&mut self, mut ask: PendingAsk, markdown: String, kind: Ask, at: popup::Asked, w: &Workers) {
        ask.hovered = Some(markdown);
        ask.asked = Some(at.clone());
        let request = self.file(ask);
        w.lsp.query(request, kind, at.path, at.by, at.line, at.character, Detail::None, None);
    }

    /// Hover a type where it is declared, for one TypeScript would not resolve
    /// where it is written.
    fn hover_type(&mut self, ask: PendingAsk, held: String, places: Vec<crate::workers::lsp::Loc>, w: &Workers) {
        let (Some(place), Some(asked)) = (places.into_iter().next(), ask.asked.clone()) else {
            return self.open_hover(ask, held, None, w);
        };
        let at = popup::Asked { path: place.path, line: place.line, character: place.character, ..asked };
        let at = self.addressed(at, w);
        self.hold(ask, held, Ask::Hover, at, w);
    }

    /// The language an answer is about: that of the block of code, where it was
    /// asked in one.
    pub(super) fn language_of(&self, ask: &PendingAsk) -> Language {
        let own = || self.docs.get(ask.doc).map(|doc| doc.spoken());
        ask.asked.as_ref().map(|asked| asked.language).or_else(own).unwrap_or_default()
    }

    /// Show a hover, once the comment it was made from has been looked for:
    /// TypeScript leaves out some of what the tags in one say.
    fn look_for_comment(&mut self, ask: PendingAsk, markdown: String, w: &Workers) {
        let script = self.language_of(&ask).is_script();
        let documented = markdown.splitn(3, "```").nth(2).is_some_and(|prose| !prose.trim().is_empty());
        let next = match (unresolved(&markdown), documented) {
            (true, _) => Some(Ask::TypeDefinition),
            (false, true) => Some(Ask::Definition),
            (false, false) => None,
        };
        match (next.filter(|_| script), ask.asked.clone()) {
            (Some(kind), Some(at)) => self.hold(ask, markdown, kind, at, w),
            _ => self.open_hover(ask, markdown, None, w),
        }
    }

    /// Read the comment above where a hover's name is declared, from the buffer
    /// where the file is open and from the disk where it is not.
    fn read_comment(&mut self, mut ask: PendingAsk, markdown: String, reply: LspReply, w: &Workers) {
        let place = match reply {
            LspReply::Locations(places) => places.into_iter().next(),
            _ => None,
        };
        let Some(place) = place else { return self.open_hover(ask, markdown, None, w) };
        if let Some(doc) = self.doc_named(&place.path).and_then(|id| self.docs.get(id)) {
            let to = doc.char_of_lsp(place.line, place.character);
            let first = doc.line_of(to).saturating_sub(crate::syntax::jsdoc::LINES_ABOVE);
            let text = doc.text.slice(doc.text.line_to_char(first)..to).to_string();
            return self.open_hover(ask, markdown, crate::syntax::jsdoc::above(&text), w);
        }
        ask.hovered = Some(markdown);
        let request = self.file(ask);
        w.fs.comment_above(request, place.path, place.line, place.character);
    }

    /// Run one of the offers a server made.
    ///
    /// Not a question about a position, so it does not go through
    /// [`AppState::lsp_query`] — but it comes back as a reply like any other,
    /// so it is written in the book the same way: the answer is a set of
    /// changes, and a set of changes computed against text that has moved on
    /// is dropped rather than applied, which is what the version in there is
    /// for.
    pub(super) fn lsp_invoke(&mut self, view: TabId, answer: u64, index: usize, w: &Workers) {
        self.invoke(view, answer, index, false, &PendingAsk::new(Ask::Actions, view, 0, DocId::default(), 0), w);
    }

    /// The offer, or with `edited` only the command that follows its edit. On
    /// behalf of the question it answers, whose save may be waiting for it.
    fn invoke(&mut self, view: TabId, answer: u64, index: usize, edited: bool, behalf: &PendingAsk, w: &Workers) {
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let doc_id = editor.doc;
        let anchor = editor.cursor();
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        let (Some(path), version) = (doc.path.clone(), doc.version) else {
            return;
        };
        let offered = self.offered.iter().find(|offered| offered.answer == answer);
        let texts = match offered.map(|offered| &offered.footing) {
            Some(Footing::Texts(texts)) => texts.clone(),
            _ => Vec::new(),
        };
        let asked = offered.and_then(|offered| offered.asked.clone());
        let of_block = asked.as_ref().filter(|asked| self.host_of(&asked.path) == Some(doc_id)).map(|asked| asked.path.clone());
        let Some(by) = asked.as_ref().map(|asked| asked.by.clone()) else {
            return self.set_status("that offer is no longer on the table");
        };
        let path = of_block.unwrap_or(path);
        let anchor = anchor.min(doc.len_chars());
        let footing = Footing::Offer { answer, index, texts };
        let (kind, save, rest) = (behalf.kind, behalf.save, behalf.rest.clone());
        let request = self.file(PendingAsk { footing, auto: save, save, rest, asked, quiet: Some(w.fs.quiet()), ..PendingAsk::new(kind, view, anchor, doc_id, version) });
        w.lsp.invoke(request, answer, index, edited, path, by, self.patience(save));
    }

    /// Ask what call the caret is in, if the typing is the kind that changes
    /// the answer.
    ///
    /// The bracket that opens a call and the comma that moves to the next
    /// argument, and nothing else: those are the two characters after which
    /// the answer is different from the one before, and asking on every letter
    /// would be a round trip per keystroke for a box that says the same thing.
    /// The closing bracket is the call being finished, and takes the box down:
    /// what it asks is whether there is another call around that one.
    ///
    /// While one is up, a letter typed inside it keeps it: the popup follows
    /// the caret's line, and it is the arguments being typed that it is about.
    pub(super) fn refresh_signature(&mut self, view: TabId, op: &EditOp, w: &Workers) {
        if !self.lsp_settings.signature_while_typing {
            return;
        }
        let typed = match op {
            EditOp::Insert(text) => single_char(text),
            _ => None,
        };
        let Some(typed) = typed else {
            // Taken out or pasted in, there may be a comma in it, or the call.
            if self.box_showing(view) {
                self.ask_signature(view, w);
            }
            return;
        };
        let asks = matches!(typed, '(' | ',') || self.able_here(view).is_some_and(|able| able.signature.contains(&typed));
        let ended = typed == ')' && self.box_showing(view);
        if ended {
            self.close_popup_of(view, w);
        }
        if asks || ended {
            self.ask_signature(view, w);
        }
    }

    fn box_showing(&self, view: TabId) -> bool {
        self.popup_at(|popup| popup.origin == view && popup.is_of_typing()).is_some()
    }

    /// Take down the box about a call the caret has left. The primary caret, as
    /// with the question: one box, about the call it was asked for.
    pub(super) fn settle_signature(&mut self, w: &Workers) {
        let Some(popup) = self.all_popups().find(|popup| popup.is_of_typing()) else { return };
        let origin = popup.origin;
        let inside = self.views.get(&origin).is_some_and(|view| {
            self.docs.get(view.doc).is_some_and(|doc| expand::in_same_brackets(&doc.text, popup.anchor, view.cursor(), &|at| doc.place_of(at)))
        });
        if !inside {
            self.close_popup_of(origin, w);
        }
    }

    fn ask_signature(&mut self, view: TabId, w: &Workers) {
        self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Signature) }, w);
    }

    /// Have the server lay out what was just typed, where it wants to know of
    /// that character.
    ///
    /// One caret only: each answer is about the text before any of the others,
    /// so of a column of carets all but the first would be laid out wrong.
    ///
    /// Says whether it was asked to.
    pub(super) fn lay_out_typed(&mut self, view: TabId, op: &EditOp, w: &Workers) -> bool {
        if !self.format_settings.while_typing {
            return false;
        }
        let typed = match op {
            EditOp::Insert(text) => single_char(text),
            EditOp::Newline => Some('\n'),
            _ => None,
        };
        let Some(text) = typed.filter(|typed| self.able(view).is_some_and(|able| able.typed.contains(typed))) else { return false };
        if self.views.get(&view).is_none_or(|view| view.carets().len() != 1) {
            return false;
        }
        let Some(doc) = self.doc_of(view) else { return false };
        let detail = Detail::Typed { text, width: self.tab_width(doc), spaces: !self.indent_tabs(doc) };
        self.lsp_query(view, Question { auto: true, detail, ..Question::about(Ask::Typed) }, w);
        true
    }

    /// What a question needs beyond the position, worked out from the view.
    ///
    /// Two of them need something: a code action is about a *run* of text —
    /// what is selected, or the character the caret is on when nothing is —
    /// and a formatter has to be told what this file indents with or it will
    /// lay it out with whatever it prefers. Everything else is the position
    /// and nothing more.
    pub(super) fn ask_detail(&self, view: TabId, kind: Ask, at: Option<usize>) -> Detail {
        if !matches!(kind, Ask::Actions | Ask::Format | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll) {
            return Detail::None;
        }
        let Some(editor) = self.views.get(&view) else {
            return Detail::None;
        };
        let Some(doc) = self.docs.get(editor.doc) else {
            return Detail::None;
        };
        // The primary caret's, which is the third rule's one exception said
        // out loud: a question is about one run and its answer is one list or
        // one layout, and asking it at every caret would be one popup per
        // caret over the top of each other.
        let caret = editor.primary();
        let (start, end) = match at {
            _ if kind.only().is_some() => (0, doc.len_chars()),
            Some(at) => (at.min(doc.len_chars()), at.min(doc.len_chars())),
            None => caret.range(),
        };
        let run = || {
            let (line, character) = doc.lsp_position(start);
            let (end_line, end_character) = doc.lsp_position(end);
            crate::workers::lsp::Span { line, character, end_line, end_character }
        };
        match kind {
            Ask::Actions | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll => Detail::Run(run()),
            _ => Detail::Layout {
                width: self.tab_width(doc),
                spaces: !self.indent_tabs(doc),
                final_newline: self.auto_edits(doc).final_newline,
                // A selection is "lay these lines out"; no selection is the
                // whole file. A save never has one — see `save_tab`.
                run: (start != end).then(run),
            },
        }
    }

    /// Write the file behind a view, with no formatter in front of it.
    ///
    /// The second half of [`AppState::save_tab`], split out because a save can
    /// now be waiting on a round trip: every way that round trip can end —
    /// answered, superseded, dropped, refused, about text that has moved on —
    /// comes here, so a Ctrl+S is a file written whatever the server does.
    pub(super) fn write_now(&mut self, tab: TabId, w: &Workers) {
        if let Some(doc) = self.views.get(&tab).map(|v| v.doc) {
            self.write_doc(doc, Some(tab), w);
        }
    }

    /// The save that was waiting on a question, if one was, now that nothing
    /// will come of the question. The view it was asked from may be gone.
    fn save_anyway(&mut self, ask: &PendingAsk, w: &Workers) {
        if ask.save {
            self.write_doc(ask.doc, self.views.contains_key(&ask.view).then_some(ask.view), w);
        }
    }

    /// The same for a document, whose asking view may have closed since.
    pub(super) fn write_doc(&mut self, doc_id: DocId, tab: Option<TabId>, w: &Workers) {
        self.write_doc_as(doc_id, tab, false, w);
    }

    pub(super) fn write_doc_as(&mut self, doc_id: DocId, tab: Option<TabId>, as_administrator: bool, w: &Workers) {
        // One write is coming already, of the text as it is by then.
        if let Some(waiting) = self.trimming.get_mut(&doc_id) {
            waiting.as_administrator |= as_administrator;
            return;
        }
        // The text of a picture is none, and would be written over it.
        let Some(doc) = self.docs.get(doc_id).filter(|doc| doc.picture.is_none()) else { return };
        let lines = match self.auto_edits(doc).trim && !doc.read_only && doc.path.is_some() {
            true => trailing_blanks(doc, &|_| false).iter().map(|edit| doc.text.char_to_line(edit.start)).filter(|line| is_unread(doc, *line)).collect(),
            false => Vec::new(),
        };
        let version = doc.version;
        if !lines.is_empty()
            && let Some(text) = self.highlight_request(doc_id)
        {
            self.trimming.insert(doc_id, Trimming { version, tab, as_administrator });
            return w.highlight.strings(crate::workers::highlight::StringsRequest { lines: lines.into_iter().rev().collect(), text: Box::new(text) });
        }
        self.write_tidied(doc_id, tab, as_administrator, None, w);
    }

    /// What a save waited for to take the blanks off the ends of lines. Of text
    /// that has moved on, the lines it was about are left alone.
    pub(super) fn strings_found(&mut self, doc_id: DocId, version: u64, lines: Vec<usize>, w: &Workers) {
        let Some(waiting) = self.trimming.remove(&doc_id) else { return };
        let is_of_this = waiting.version == version && self.docs.get(doc_id).is_some_and(|doc| doc.version == version);
        let tab = waiting.tab.filter(|tab| self.views.contains_key(tab));
        self.write_tidied(doc_id, tab, waiting.as_administrator, is_of_this.then_some(&lines[..]), w);
    }

    fn write_tidied(&mut self, doc_id: DocId, tab: Option<TabId>, as_administrator: bool, asked: Option<&[usize]>, w: &Workers) {
        let Some(path) = self.docs.get(doc_id).and_then(|d| d.path.clone()) else {
            return;
        };
        if let Some(tab) = tab.or_else(|| self.views.iter().find(|(_, view)| view.doc == doc_id).map(|(id, _)| *id)) {
            self.follow_config(tab, doc_id, w);
            self.tidy_for_save(tab, doc_id, asked, w);
        }
        let Some(doc) = self.docs.get(doc_id) else { return };
        // `saving` is what says the write is in flight; the reply says what
        // the file holds when it lands. Between the two, a notification about
        // this path is about a file we are in the middle of writing.
        let state = doc.history.state();
        for by in doc.servers.iter().filter(|by| self.able.get(*by).is_some_and(|able| able.will_save)) {
            w.lsp.will_save(path.clone(), by.clone());
        }
        self.next_save += 1;
        let (text, encoding) = (doc.text.clone(), doc.encoding);
        self.saving.insert(self.next_save, Saving { path: path.clone(), state, text, encoding, is_left: false, strays: Vec::new() });
        match as_administrator {
            true => (w.administrator)(&w.actions, self.next_save, path, doc.text.clone(), doc.encoding),
            false => w.fs.write_file(self.next_save, path, doc.text.clone(), doc.encoding),
        }
        // And the run of typing ends here, whatever the clock says. A save
        // names a state — this one — and the next character would otherwise
        // join the transaction that state is the end of, mint it a new name,
        // and leave the text that was written unreachable: undo would step
        // straight past it to before the run began. Saving is as deliberate as
        // a pause, and it is the state the user is most likely to want back.
        if let Some(doc) = self.docs.get_mut(doc_id) {
            doc.history.end_run();
        }
    }

    /// Open the field a new name is typed into, over the run the server named.
    pub(super) fn open_rename(&mut self, ask: &PendingAsk, span: crate::workers::lsp::Span, placeholder: String) {
        let Some(doc) = self.docs.get(ask.doc) else { return };
        let start = doc.char_of_lsp(span.line, span.character);
        let end = doc.char_of_lsp(span.end_line, span.end_character).max(start);
        // What it opens on: what the server said it reads, else the text of
        // the run it pointed at. The two agree for every server that answers
        // both, and the second is the answer for the ones that send a range
        // and no placeholder.
        let name = match placeholder.trim().is_empty() {
            true => doc.text.slice(start..end.min(doc.len_chars())).to_string(),
            false => placeholder,
        };
        // Asked about the start of the run, not about wherever the caret was:
        // a caret at the end of `foo` is inside the name, and a caret one
        // character further on is not.
        self.open_rename_field(ask.view, start, name);
    }

    /// The same field, opened on this editor's own idea of the word — for a
    /// server that does not answer what a name is here, which is most of the
    /// older ones.
    pub(super) fn open_rename_on_word(&mut self, ask: &PendingAsk) {
        let separators = self.settings_for(self.syntax_of(ask.doc)).word_separators.clone();
        let Some(doc) = self.docs.get(ask.doc) else { return };
        let at = ask.anchor.min(doc.len_chars());
        let (start, end) = word_at(&doc.text, at, &separators);
        let name = doc.text.slice(start..end).to_string();
        if name.trim().is_empty() {
            self.set_status("nothing to rename here");
            return;
        }
        self.open_rename_field(ask.view, start, name);
    }

    pub(super) fn open_rename_field(&mut self, view: TabId, at: usize, name: String) {
        if let Some(window) = self.window_of_view(view) {
            self.window = window;
        }
        self.win_mut().palette = Some(palette::Palette::rename(view, at, name));
    }

    /// Where a stop in one of these edits is once they are made, where they are
    /// about the file that was asked about.
    fn run_of_stop(&self, ask: &PendingAsk, fixes: &[Fix], stop: &crate::workers::lsp::Stop) -> Option<(usize, usize)> {
        let doc = self.docs.get(ask.doc).filter(|doc| doc.path.as_ref() == Some(&stop.path))?;
        let edits: Vec<_> = fixes
            .iter()
            .filter_map(|fix| match fix {
                Fix::Edit { path, edits, .. } if *path == stop.path => Some(edits),
                _ => None,
            })
            .flatten()
            .cloned()
            .collect();
        let (own, text) = (doc.char_of_lsp(stop.span.line, stop.span.character), doc.line_ending.applied(&stop.text));
        let (mut added, mut removed) = (0, 0);
        for (start, end, new) in document::placed(&doc.text, doc.line_ending, &edits)? {
            if start == own && new == text {
                // Its lines end as the file's do by then.
                let along = |chars: usize| {
                    let before: String = stop.text.chars().take(chars).collect();
                    start + added - removed + doc.line_ending.applied(&before).chars().count()
                };
                return Some((along(stop.run.0), along(stop.run.1)));
            }
            added += new.chars().count();
            removed += end - start;
        }
        None
    }

    /// Start renaming what is at a place a server wrote, where that is the file
    /// being typed in: anywhere else the name can wait.
    pub(super) fn rename_at(&mut self, path: &Path, line: usize, character: usize, w: &Workers) {
        let Some(view) = self.active_tab_id() else { return };
        let Some(doc) = self.doc_of(view).filter(|doc| doc.path.as_deref() == Some(path)) else { return };
        let at = doc.char_of_lsp(line, character);
        // One caret: a server names one place, and a rename is of one name.
        if let Some(editor) = self.views.get_mut(&view) {
            editor.set_cursor(at, false);
        }
        self.lsp_query(view, Question { at: Some(at), ..Question::about(Ask::Naming) }, w);
    }

    /// The page of the popup about a call: one signature of it, in a fenced
    /// block so its own grammar colours it, with the argument the caret is at
    /// marked and what is said about that below.
    fn signature_page(&self, language: Language, signature: &Signature) -> Option<Document> {
        // JavaScript's are written in types, which its own grammar does not read.
        let written_in = if language == Language::JavaScript { Language::TypeScript } else { language };
        let markdown = format!("```{}\n{}\n```\n\n{}\n", written_in.lsp_id(), signature.label, signature.doc.trim());
        let rendered = crate::syntax::markdown::render(&markdown, language, Some(self.lsp_settings.popup_code_width));
        if rendered.text.trim().is_empty() {
            return None;
        }
        let mut page = Document::rendered(Ask::Signature.label().to_string(), rendered, language);
        if let Some(run) = signature.active {
            page.mark_argument(&signature.label, run);
        }
        Some(page)
    }

    /// The popup about the call an answer is about, or the new page of the
    /// hover whose arrow asked.
    fn open_signature(&mut self, ask: &PendingAsk, mut calls: Overloads, w: &Workers) {
        let before = self.all_popups().find(|popup| popup.origin == ask.view).map(|popup| (popup.id, popup.overloads.clone()));
        let chosen = match before {
            Some((id, Some(Others::Unread { at, turned, .. }))) if at == ask.anchor && turned != 0 => {
                calls.shown = around(calls.shown, turned, calls.all.len());
                return self.show_overload(id, calls, w);
            }
            // Asked again for the next argument, what was turned to stays.
            Some((_, Some(Others::Read { calls: had, chosen: true }))) if had.all.iter().map(|one| &one.label).eq(calls.all.iter().map(|one| &one.label)) => {
                calls.shown = had.shown;
                true
            }
            _ => false,
        };
        let Some(page) = calls.all.get(calls.shown).and_then(|one| self.signature_page(self.language_of(ask), one)) else { return };
        let doc = self.docs.insert(page);
        let mut view = self.new_view(doc);
        view.prefs = composed_prefs(true);
        // Transient whenever the typing asked for it: it must not take the
        // keyboard from the arguments being typed into, and it goes when the
        // caret leaves the call.
        let opening = Opening {
            origin: ask.view,
            anchor: ask.anchor,
            kind: PopupKind::Signature,
            transient: ask.auto,
            asked: ask.asked.clone(),
            overloads: (calls.all.len() > 1).then_some(Others::Read { calls, chosen }),
        };
        self.open_popup(view, opening, w);
    }

    /// The popup whose overloads a chord goes through: the innermost with any.
    pub fn overloaded(&self) -> Option<TabId> {
        self.win().popups.iter().rev().find(|popup| popup.overloads.is_some()).map(|popup| popup.id)
    }

    pub(super) fn turn_overload(&mut self, view: TabId, back: bool, w: &Workers) {
        let by = if back { -1 } else { 1 };
        let Some((window, index)) = self.popup_at(|popup| popup.id == view) else { return };
        let Some(popup) = self.windows.iter_mut().find(|win| win.id == window).and_then(|win| win.popups.get_mut(index)) else { return };
        match &mut popup.overloads {
            Some(Others::Unread { at, turned, .. }) => {
                *turned += by;
                let (origin, at) = (popup.origin, *at);
                // Pressed, it is no longer the pointer passing over.
                popup.transient = false;
                if !self.asks.values().any(|ask| ask.kind == Ask::Signature && ask.view == origin && ask.anchor == at) {
                    self.lsp_query(origin, Question { at: Some(at), ..Question::about(Ask::Signature) }, w);
                }
            }
            Some(Others::Read { calls, .. }) => {
                let mut calls = calls.clone();
                calls.shown = around(calls.shown, by, calls.all.len());
                self.show_overload(view, calls, w);
            }
            None => {}
        }
    }

    /// Put another signature in a popup that stays where it is.
    fn show_overload(&mut self, id: TabId, calls: Overloads, w: &Workers) {
        let Some((window, index)) = self.popup_at(|popup| popup.id == id) else { return };
        let language = self.popup_asked(id).map(|asked| asked.language).unwrap_or_default();
        let Some(page) = calls.all.get(calls.shown).and_then(|one| self.signature_page(language, one)) else { return };
        // What was opened from the page that goes has nothing to hang from.
        self.close_popup_of(id, w);
        let doc = self.docs.insert(page);
        let mut view = self.new_view(doc);
        view.prefs = composed_prefs(true);
        self.release_view(id, w);
        self.views.insert(id, view);
        if let Some(popup) = self.windows.iter_mut().find(|win| win.id == window).and_then(|win| win.popups.get_mut(index)) {
            popup.kind = PopupKind::Signature;
            popup.overloads = Some(Others::Read { calls, chosen: true });
        }
        self.request_highlight(doc, w);
    }

    /// The overloads a hover says there are and does not show, where it is of a
    /// call in a file: a signature is only told from inside one.
    pub(super) fn unread_overloads(&self, ask: &PendingAsk, markdown: &str) -> Option<Others> {
        let more = more_overloads(markdown)?;
        let doc = self.docs.get(ask.doc).filter(|doc| doc.path.is_some())?;
        let name = doc.text.get_chars_at(ask.anchor)?.take_while(|&c| c.is_alphanumeric() || matches!(c, '_' | '$')).count();
        let at = ask.anchor + name + 1;
        (doc.text.get_char(at - 1) == Some('(')).then_some(Others::Unread { at, more, turned: 0 })
    }

    /// Make the changes a server asked for.
    ///
    /// The split is the point: a file that is *open* is edited in its buffer,
    /// so the change is one Ctrl+Z and every view of it follows; a file nobody
    /// has open is rewritten on disk by the fs worker, because there is no
    /// buffer to undo into and opening thirty tabs to rename a symbol is not a
    /// rename. One undo step per buffer, which is what a history per document
    /// means — a rename across four open files is four presses to take back,
    /// and saying so on the status line is the honest thing to do.
    ///
    /// Deleting files is refused, and the refusal is *said*: an answer that
    /// quietly lost half of itself is worse than one that names the half it
    /// lost.
    ///
    /// And none of them is, when a file they touch has moved on from the text
    /// they were worked out against: half a rename is worse than none, and one
    /// in the wrong places is worse than either. Whether the text is now what
    /// they make of it, which it may have been already.
    pub(super) fn apply_fixes(&mut self, fixes: Vec<Fix>, footing: &Footing, w: &Workers) -> bool {
        let fixes = gathered(Self::before_moves(fixes));
        let stale = fixes.iter().any(|fix| {
            let Fix::Edit { path, version, .. } = fix else { return false };
            let Some(id) = self.doc_by_path(path) else { return false };
            let Some(doc) = self.docs.get(id) else { return false };
            match doc.is_told() {
                true => version.or(footing.version_of(id)).is_some_and(|version| version != doc.version),
                // A server not told of it answered about what is on disk.
                false => doc.edited(),
            }
        });
        if stale {
            self.set_status("error: the text changed while the answer was coming: nothing was changed");
            return false;
        }
        // Worked out for every file before any is changed, for the same reason.
        for fix in &fixes {
            let (path, edits) = match fix {
                Fix::Edit { path, edits, .. } => (path, edits),
                Fix::Create { path, .. } | Fix::Moved { to: path, .. } if self.doc_by_path(path).is_some() => {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    self.set_status(format!("error: {name} is there already: nothing was changed"));
                    return false;
                }
                _ => continue,
            };
            let Some(doc) = self.doc_by_path(path).and_then(|id| self.docs.get(id)) else { continue };
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if doc.read_only {
                self.set_status(format!("error: {name} is read-only: nothing was changed"));
                return false;
            }
            if document::placed(&doc.text, doc.line_ending, edits).is_none() {
                self.set_status(format!("error: the language server's edits to {name} overlap: nothing was changed"));
                return false;
            }
        }
        let (mut buffers, mut files, mut made, mut refused) = (0usize, 0usize, 0usize, 0usize);
        // rust-analyzer says only that a module's file moves, and what that
        // changes when it is asked about the move. Edits said along with one
        // are all there are, and asking would have them made twice.
        let only_moves = fixes.iter().all(|fix| matches!(fix, Fix::Moved { .. }));
        let mut moves = Vec::new();
        for fix in fixes {
            match fix {
                Fix::Edit { path, edits, .. } => match self.doc_by_path(&path) {
                    Some(doc) => {
                        if self.apply_lsp_edits(doc, &edits, w) {
                            buffers += 1;
                        }
                    }
                    None => {
                        let since = match footing {
                            Footing::Since(asked) => Some(*asked),
                            _ => None,
                        };
                        w.fs.splice(path, edits, since);
                        files += 1;
                    }
                },
                // Through the fs worker, whose reply is a `PathMoved` — the
                // one thing allowed to retarget a buffer (the fifth rule).
                Fix::Moved { from, to } => moves.push((from, to)),
                Fix::Create { path, edits } => {
                    w.fs.make(path, edits);
                    made += 1;
                }
                Fix::Delete(_) => refused += 1,
            }
        }
        let moved = moves.len();
        match only_moves {
            true if moved > 0 => self.move_with(moves, true, w),
            _ => moves.into_iter().for_each(|(from, to)| w.fs.rename_to_new(from, to)),
        }
        let mut said = Vec::new();
        if buffers > 0 {
            said.push(plural(buffers, "buffer", "buffers"));
        }
        if files > 0 {
            said.push(format!("{} on disk", plural(files, "file", "files")));
        }
        if made > 0 {
            said.push(format!("{} made", plural(made, "file", "files")));
        }
        if moved > 0 {
            said.push(format!("{} moved", plural(moved, "file", "files")));
        }
        match (said.is_empty(), refused) {
            (true, 0) => {}
            (true, _) => self.set_status("that would delete files, which is not done here"),
            (false, 0) => self.set_status(format!("changed {}", said.join(", "))),
            (false, _) => self.set_status(format!(
                "changed {}; left alone {} it asked to delete",
                said.join(", "),
                plural(refused, "file", "files")
            )),
        }
        !said.is_empty() || refused == 0
    }

    /// The version of every open document.
    fn texts(&self) -> Vec<(DocId, u64)> {
        self.docs.iter().map(|(id, doc)| (id, doc.version)).collect()
    }

    /// Move files because the user said so, asking the servers what else has to
    /// change. The move does not wait: what they say is held until it is made.
    pub(super) fn move_files(&mut self, files: Vec<(PathBuf, PathBuf)>, w: &Workers) {
        if files.is_empty() {
            return;
        }
        self.move_with(files, false, w);
    }

    /// `agreed` is for moves whose followers go without saying.
    fn move_with(&mut self, files: Vec<(PathBuf, PathBuf)>, agreed: bool, w: &Workers) {
        let gone = files.iter().map(|(from, to)| (from.clone(), Some(to.clone()))).collect();
        let request = self.expect(gone, agreed);
        w.lsp.moving(request, files.clone());
        for (from, to) in files {
            match agreed {
                // A server's, which says nothing of what is there.
                true => w.fs.rename_to_new(from, to),
                false => w.fs.rename(from, to),
            }
        }
    }

    /// The same for files going for good.
    pub(super) fn remove_files(&mut self, paths: Vec<PathBuf>, permanent: bool, w: &Workers) {
        let request = self.expect(paths.iter().map(|path| (path.clone(), None)).collect(), false);
        w.lsp.deleting(request, paths.clone());
        w.fs.remove(paths, permanent);
    }

    /// Hold what the servers will say about files on their way.
    fn expect(&mut self, files: Vec<(PathBuf, Option<PathBuf>)>, agreed: bool) -> u64 {
        let request = self.next_request();
        // Whether anything comes of one is never said, so the oldest go.
        if self.moves.len() == SERVER_QUESTIONS {
            self.moves.remove(0);
        }
        self.moves.push(Moves {
            request,
            left: files.clone(),
            asked: std::time::SystemTime::now(),
            texts: self.texts(),
            fixes: Vec::new(),
            files,
            agreed,
        });
        request
    }

    /// A path is where it was going.
    pub(super) fn arrived(&mut self, from: &Path, to: &Path, w: &Workers) {
        let is_it = |moved: &(PathBuf, Option<PathBuf>)| moved.0 == from && moved.1.as_deref() == Some(to);
        let Some(at) = self.moves.iter().position(|moves| moves.left.iter().any(is_it)) else { return };
        self.moves[at].left.retain(|moved| !is_it(moved));
        if self.moves[at].left.is_empty() {
            let moved = self.moves[at].files.iter().filter_map(|(from, to)| Some((from.clone(), to.clone()?)));
            w.lsp.moved(moved.collect());
            self.offer_to_follow(at, w);
        }
    }

    /// And these are nowhere any more.
    pub(super) fn left_for_good(&mut self, paths: Vec<PathBuf>, w: &Workers) {
        let is_it = |gone: &(PathBuf, Option<PathBuf>)| gone.1.is_none() && paths.contains(&gone.0);
        if let Some(at) = self.moves.iter().position(|moves| moves.left.iter().any(is_it)) {
            self.moves[at].left.retain(|gone| !is_it(gone));
            self.offer_to_follow(at, w);
        }
        w.lsp.deleted(paths);
    }

    /// Ask whether to make what the servers want changed after a move, once it
    /// is made. Asked, because files nobody has open have no undo.
    fn offer_to_follow(&mut self, at: usize, w: &Workers) {
        let Some(moves) = self.moves.get_mut(at).filter(|moves| moves.left.is_empty() && !moves.fixes.is_empty()) else { return };
        // Every server had its say, and two of them may be about one file.
        let mut fixes = gathered(std::mem::take(&mut moves.fixes));
        let (asked, files, agreed) = (moves.asked, moves.files.clone(), moves.agreed);
        // A file that is gone has nothing to change in it.
        let gone = |path: &Path| files.iter().any(|(from, to)| to.is_none() && path.starts_with(from));
        fixes.retain(|fix| !matches!(fix, Fix::Edit { path, .. } if gone(path)));
        if fixes.is_empty() {
            return;
        }
        let mut about = Vec::new();
        for fix in &mut fixes {
            let (path, version) = match fix {
                Fix::Edit { path, version, .. } => (path, version),
                Fix::Create { path, .. } => {
                    about.push(path.display().to_string());
                    continue;
                }
                Fix::Moved { .. } | Fix::Delete(_) => continue,
            };
            // Named by where it was, and it is there no longer.
            if let Some(now) = files.iter().find_map(|(from, to)| match (path.strip_prefix(from).ok()?, to.as_ref()?) {
                (rest, to) if rest.as_os_str().is_empty() => Some(to.clone()),
                (rest, to) => Some(to.join(rest)),
            }) {
                *path = now;
            }
            if let Some((id, doc)) = self.doc_by_path(path).and_then(|id| Some((id, self.docs.get(id)?))) {
                let then = self.moves[at].texts.iter().find(|(text, _)| *text == id).map(|(_, version)| *version);
                *version = version.or(then).or(Some(doc.version));
            }
            about.push(path.display().to_string());
        }
        if agreed {
            self.apply_fixes(fixes, &Footing::Since(asked), w);
            return;
        }
        let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let what = match &files[..] {
            [(from, None)] => format!("{} is gone.", name(from)),
            [(_, Some(to))] => format!("{} is somewhere else now.", name(to)),
            [(_, None), ..] => "What was deleted is gone.".to_string(),
            _ => "What was moved is somewhere else now.".to_string(),
        };
        let update = dialog::Button::new("Update", Action::FollowMove { fixes, asked });
        self.ask(
            dialog::Dialog {
                title: "Update References".into(),
                message: format!("{what} The language server would change these files to match:"),
                buttons: vec![update, dialog::Button::cancel("Leave Them")],
                paths: Vec::new(),
                default: 1,
                cancel: 1,
            }
            .about(about),
        );
    }

    /// The server that can look through the project a view's file is in, and
    /// whether it is at it.
    pub fn checks_project(&self, view: TabId) -> Option<bool> {
        Some(self.checked.get(self.checker(view)?) == Some(&true))
    }

    fn checker(&self, view: TabId) -> Option<&Key> {
        self.doc_of(view)?.servers.iter().find(|by| by.1.is_some() && self.able.get(*by).is_some_and(|able| able.check))
    }

    pub(super) fn check_project(&mut self, view: TabId, w: &Workers) {
        let path = self.doc_of(view).and_then(|doc| doc.path.clone());
        let (Some(running), Some(by), Some(path)) = (self.checks_project(view), self.checker(view).cloned(), path) else {
            return self.set_status("this file's language server only checks the files that are open");
        };
        match running {
            true => w.lsp.uncheck(by),
            false => w.lsp.check(path, by, self.find_settings.ignore.clone()),
        }
    }

    pub(super) fn project_checked(&mut self, by: Key, checking: crate::workers::lsp::Checking) {
        use crate::workers::lsp::{Checking, Ended};
        let ended = match checking {
            Checking::Began => {
                // What an earlier look found may have been put right since.
                self.forget_elsewhere(&by);
                self.checked.insert(by, true);
                return self.set_status("checking the whole project…");
            }
            Checking::Handed => return self.set_status("checking the whole project: Show Problems lists what is found as it is"),
            Checking::Over(ended) => ended,
        };
        let said = match &ended {
            Ended::Whole { missed } => {
                let (errors, warnings) = self.problems_of(&by);
                let missed = match missed {
                    0 => String::new(),
                    n => format!(", {} could not be checked", plural(*n, "file", "files")),
                };
                format!("checked the whole project: {}, {}{missed}", plural(errors, "error", "errors"), plural(warnings, "warning", "warnings"))
            }
            Ended::Stopped => "stopped checking the project".to_string(),
            Ended::Failed(why) => format!("could not check the project: {why}"),
        };
        self.checked.insert(by, false);
        self.set_status(said);
    }

    /// The errors and warnings known of in a server's project, open or not.
    fn problems_of(&self, by: &Key) -> (usize, usize) {
        let served = self.docs.values().filter(|doc| doc.is_served_by(by)).filter_map(|doc| doc.diagnostics.get());
        let open = served.flat_map(|items| items.iter()).filter(|item| item.by == by.0);
        let rest = self.elsewhere.values().filter_map(|said| said.get(by)).flatten();
        open.chain(rest).fold((0, 0), |(errors, warnings), item| match item.severity {
            document::Severity::Error => (errors + 1, warnings),
            document::Severity::Warning => (errors, warnings + 1),
            _ => (errors, warnings),
        })
    }

    /// Forget what a server said about files it was not told of.
    pub(super) fn forget_elsewhere(&mut self, by: &Key) {
        self.elsewhere.retain(|_, said| {
            said.remove(by);
            !said.is_empty()
        });
    }

    /// An edit after a move names the file by where it will be. It is still
    /// where it was: moves are made last, and come back later.
    pub(super) fn before_moves(mut fixes: Vec<Fix>) -> Vec<Fix> {
        let mut moves: Vec<(PathBuf, PathBuf)> = Vec::new();
        for fix in &mut fixes {
            match fix {
                Fix::Moved { from, to } => moves.push((from.clone(), to.clone())),
                Fix::Edit { path, .. } => {
                    *path = moves.iter().rev().fold(path.clone(), |path, (from, to)| match path.strip_prefix(to) {
                        Ok(rest) if rest.as_os_str().is_empty() => from.clone(),
                        Ok(rest) => from.join(rest),
                        Err(_) => path,
                    });
                }
                Fix::Create { .. } | Fix::Delete(_) => {}
            }
        }
        fixes
    }

    /// A layout that rewrites lines whole goes the way of a formatter's: what
    /// changed in them is found off this thread, and the save waits for it. So
    /// does one of a file that stays without a final newline, which is seen to
    /// where a formatter's is. Whether it does.
    fn lay_out_narrowly(&mut self, ask: &PendingAsk, fixes: &[Fix], w: &Workers) -> bool {
        let [Fix::Edit { edits, .. }] = fixes else { return false };
        let Some(doc) = self.docs.get(ask.doc).filter(|doc| doc.version == ask.version && !doc.read_only) else { return false };
        if !self.stays_unterminated(doc) && !edits.iter().any(|(span, _)| span.end_line > span.line + 1) {
            return false;
        }
        let Some(runs) = document::placed(&doc.text, doc.line_ending, edits) else { return false };
        let text = doc.text.clone();
        let request = self.next_request();
        self.formats.insert(request, PendingFormat { view: ask.view, doc: ask.doc, version: ask.version, save: ask.save });
        crate::workers::format::narrow(&w.actions, request, text, runs);
        true
    }

    /// Splice a server's edits into one open document, as one undo step.
    ///
    /// Nobody's carets: this is not something the user typed, and the text may
    /// have moved under a view in another window that is not looking at it. So
    /// every view of the document follows the text, which is what
    /// [`Carets::Nobodys`] means and what a reload already does.
    ///
    /// Bottom-up, which is the order they are applied in and the order
    /// `map_position` wants. Two edits over the same run is a server
    /// contradicting itself, and none of them is made.
    pub(super) fn apply_lsp_edits(
        &mut self,
        doc_id: DocId,
        edits: &[(crate::workers::lsp::Span, String)],
        w: &Workers,
    ) -> bool {
        self.apply_spans(doc_id, edits, None, w)
    }

    /// As part of the step that left the history at `step`, where it still is.
    fn apply_spans(
        &mut self,
        doc_id: DocId,
        edits: &[(crate::workers::lsp::Span, String)],
        step: Option<u64>,
        w: &Workers,
    ) -> bool {
        let Some(document) = self.docs.get(doc_id) else {
            return false;
        };
        // Composed text — a hover, a list of places — has no file behind it.
        if document.read_only {
            return false;
        }
        // All of it or none: a rename that took in half the places is worse
        // than one that did not happen.
        let Some(ranges) = document::placed(&document.text, document.line_ending, edits) else {
            self.set_status("error: the language server's edits overlap: nothing was changed");
            return false;
        };
        self.replace_in_step(doc_id, ranges, step, w)
    }

    /// Replace runs of a document's characters, as one undo step, carets of
    /// every view following. Runs must not overlap.
    pub(super) fn replace_runs(&mut self, doc_id: DocId, ranges: Vec<(usize, usize, String)>, w: &Workers) -> bool {
        self.replace_in_step(doc_id, ranges, None, w)
    }

    fn replace_in_step(
        &mut self,
        doc_id: DocId,
        mut ranges: Vec<(usize, usize, String)>,
        step: Option<u64>,
        w: &Workers,
    ) -> bool {
        let Some(document) = self.docs.get(doc_id) else {
            return false;
        };
        ranges.sort_by_key(|(start, _, _)| *start);
        let mut edits: Vec<Edit> = ranges
            .iter()
            .map(|(start, end, text)| Edit {
                start: *start,
                removed: document.text.slice(*start..*end).to_string(),
                inserted: text.clone(),
            })
            .filter(|edit| edit.removed != edit.inserted)
            .collect();
        edits.reverse();
        if edits.is_empty() {
            return false;
        }
        let Some(document) = self.docs.get_mut(doc_id) else {
            return false;
        };
        document.apply_edits(&edits);
        let joined = step.is_some_and(|state| document.history.extend(state, &edits));
        self.follow_edits(None, doc_id, &edits);
        if !joined {
            self.record(
                doc_id,
                Transaction::new(Carets::Nobodys, edits),
                history::Grouping::Alone,
            );
        }
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
        true
    }

    /// `lsp.json`, kept here and passed on to the worker.
    ///
    /// Two of the things in it are not questions about a popup or a pointer:
    /// how long to wait for an answer, and everything the file says about the
    /// servers themselves. Those are the worker's, and it is told rather than
    /// made to ask — it has no `AppState` to read, which is what keeps it a
    /// worker.
    ///
    /// The servers go over as an `Arc` of the map the file was read into: it
    /// is handed to every server that starts and answered to every one that
    /// asks, and copying it per question would be copying the user's JSON
    /// around for the life of the process.
    pub(super) fn set_lsp_settings(&mut self, config: crate::user::lsp::Lsp, w: &Workers) {
        let config = std::sync::Arc::new(config);
        let servers = Arc::new(Registry::of(&config));
        // The files of a language served by others now leave those they were
        // with first, while it is still known who that is.
        let changed: HashSet<Language> = servers.changed(&self.servers).collect();
        let theirs = |doc: &Document| changed.contains(&doc.spoken()) || doc.embedded.as_ref().is_some_and(|told| changed.contains(&told.language));
        let moved: Vec<DocId> = self.docs.iter().filter(|(_, doc)| !changed.is_empty() && theirs(doc)).map(|(id, _)| id).collect();
        for id in &moved {
            self.withdraw(*id, w);
        }
        let same = |id: &ServerId| servers.specs(id) == self.servers.specs(id);
        self.lsp.retain(|(id, _), _| same(id));
        self.able.retain(|(id, _), _| same(id));
        w.lsp.settings(config.clone(), servers.clone());
        (self.lsp_settings, self.servers) = (config, servers);
        for id in moved {
            self.announce_if_shown(id, w);
        }
    }

    /// Which server a question about `path` goes to.
    ///
    /// The one this document was *announced* to, which is the only one that
    /// has been told what is in it. A document's root is decided once, when it
    /// is announced, and every message about it since — every `didChange` —
    /// has gone there.
    ///
    /// Working it out again from the windows is what broke: opening and closing
    /// a second window changed the answer for a file nobody had touched. The
    /// question then went to a server that had never heard of the file —
    /// spawning an empty one — while the buffer carried on talking to the one
    /// that had. That is the fourth rule from the server's side: one file, one
    /// buffer, one server.
    ///
    /// A path that is *not* this document is a place linked from an answer: it
    /// is asked of the server whose answer that was, which named it.
    pub(super) fn query_root(&self, doc: DocId, path: &Path, language: Language) -> Root {
        self.asked_of(doc, path, language).unwrap_or_else(|| {
            let open = self.doc_by_path(path).and_then(|id| self.docs.get(id));
            match open {
                Some(document) if !document.hosts(language) => self.served_root(document),
                _ => self.project_of(path, language).cloned().flatten().or_else(|| self.folder_for(path)),
            }
        })
    }

    /// The servers there are to ask about `path`, by [`query_root`](Self::query_root).
    fn query_servers(&self, doc: DocId, path: &Path, language: Language) -> Vec<Key> {
        let open = self.doc_by_path(path).and_then(|id| self.docs.get(id)).filter(|document| !document.hosts(language));
        match (open, self.answer_shown(doc)) {
            (Some(document), _) if document.lsp_open() => document.servers.clone(),
            (_, Some(asked)) => vec![asked.by.clone()],
            _ => self.servers_at(Some(path), language, &self.query_root(doc, path, language)),
        }
    }

    /// The project a question about `path` belongs to whatever the disk says:
    /// that of the servers it is announced to, or of the one whose answer, with
    /// no file of its own, `doc` is.
    fn asked_of(&self, doc: DocId, path: &Path, language: Language) -> Option<Root> {
        if let Some(document) = self.doc_by_path(path).and_then(|id| self.docs.get(id)).filter(|document| document.lsp_open() && !document.hosts(language)) {
            return Some(document.lsp_root());
        }
        self.answer_shown(doc).map(|asked| asked.by.1.clone())
    }

    /// What was asked where a document with no file of its own is the answer.
    fn answer_shown(&self, doc: DocId) -> Option<&popup::Asked> {
        if self.docs.get(doc).is_none_or(|doc| doc.path.is_some()) {
            return None;
        }
        let answers = |popup: &&popup::Popup| self.views.get(&popup.id).is_some_and(|view| view.doc == doc);
        self.all_popups().find(answers).and_then(|popup| popup.asked.as_ref())
    }

    /// File the server's answer about where a name is used, in the view that
    /// asked, in this document's own coordinates.
    ///
    /// The ranges are turned into offsets here, once, rather than at every
    /// frame that draws them: `char_of_lsp` is a walk along a line, and paying
    /// for it per range per frame is paying for the same answer sixty times a
    /// second. They are already sorted by where they start (`parse_ranges`),
    /// which is what lets the painter find the ones on screen by binary search.
    pub(super) fn mark_occurrences(
        &mut self,
        view: TabId,
        doc: DocId,
        anchor: usize,
        spans: Vec<crate::workers::lsp::Span>,
    ) {
        let Some(document) = self.docs.get(doc) else {
            return;
        };
        let doc = document;
        let word = word_at(&doc.text, anchor, &self.settings_for(doc.syntax.as_deref()).word_separators);
        // TypeScript answers a caret in a template with the whole of it, and
        // no name is on more than one line.
        let ranges = spans
            .iter()
            .filter(|span| span.line == span.end_line)
            .map(|span| {
                let start = doc.char_of_lsp(span.line, span.character);
                (start, doc.char_of_lsp(span.end_line, span.end_character).max(start))
            })
            .filter(|(start, end)| end > start)
            .collect();
        let version = doc.version;
        if let Some(editor) = self.views.get_mut(&view) {
            editor.occurrences = Some(Occurrences { word, version, ranges });
        }
    }

    /// The run of word characters the primary caret of `view` is standing in,
    /// or `None` when it is not standing in one.
    ///
    /// The primary caret, and only it — the exception the third rule asks to
    /// be argued at the site. This asks a server one question about one
    /// position; one per caret would be one round trip per caret, unbounded by
    /// anything on screen, to underline several different names at once in the
    /// same dim colour. Which name is the one being read is exactly what
    /// `primary()` means.
    pub fn caret_word(&self, view: TabId) -> Option<(usize, usize)> {
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let at = editor.cursor().min(doc.len_chars());
        let separators = &self.settings_for(doc.syntax.as_deref()).word_separators;
        let word = run_around(&doc.text, at, WORD_REACH, |c| is_word_char(c, separators));
        (word.1 > word.0).then_some(word)
    }

    /// Every match of the row's search in this view, when the answer on hand
    /// is about the text on screen and the question in the box.
    ///
    /// Both guards, and nothing is drawn while either fails: an edit moves
    /// every offset after it, and a band left over the character it used to be
    /// under is the screen disagreeing with the state — which is the one thing
    /// laziness is never allowed to become. It comes back the frame the worker
    /// answers, a frame or two later.
    pub fn find_matches(&self, view: TabId) -> Option<&tab::Matches> {
        let shelf = self.shelves.get(&view)?;
        let buffer = shelf.buffer()?;
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let found = editor.matches.get()?;
        let asking = !shelf.query().is_empty()
            && found.asks(&buffer.query(shelf.query()), &self.settings_for(doc.syntax.as_deref()).word_separators)
            && !editor.matches.is_stale(doc.version);
        asking.then_some(found)
    }

    /// What to underline in `view` *now*: the answer the server gave, if it is
    /// still about the word the caret is in and the text that is there.
    ///
    /// Checked at the read rather than thrown away at the write, so there is no
    /// frame in which the caret has moved on and the underlines have not: the
    /// same frame that moves the caret out of the word stops drawing them, and
    /// the answer is still there if it moves back before anything is asked
    /// again.
    pub fn caret_occurrences(&self, view: TabId) -> Option<&Occurrences> {
        let editor = self.views.get(&view)?;
        let doc = self.docs.get(editor.doc)?;
        let found = editor.occurrences.as_ref()?;
        (found.version == doc.version && Some(found.word) == self.caret_word(view)).then_some(found)
    }

    /// The list of what could be typed here, as it stands *now*.
    ///
    /// The one way to reach it, and checked at the read rather than thrown
    /// away at the write, for the reason `caret_occurrences` gives: there is
    /// then no frame in which the caret has moved and the list has not. An
    /// arrow key, a click, an undo, a reload — none of them has to know this
    /// exists, and all of them take it down on the frame they happen.
    ///
    /// The caret it is about is the primary one — the exception the third rule
    /// asks to be argued at the site, and the same argument `caret_word`
    /// makes: this is one question asked of a server about one position, and
    /// which position is "where you are typing" is exactly what `primary()`
    /// means. What is *typed* when a row is accepted goes in at every caret.
    pub fn completions(&self) -> Option<&completion::Session> {
        let session = self.win().completion.as_ref()?;
        // A list belongs to the view it is being typed into, and only answers
        // while the keyboard is there. A popup in front, the file tree, a
        // palette, a dialog: each is its own keyboard, and a list left over
        // behind one of them must not be what Enter means — least of all a
        // dialog's, where Enter is answering a question (the tenth rule).
        if self.focus() != Some(session.view)
            || self.win().pane != Pane::Editor
            || self.win().palette.is_some()
            || self.win().dialog.is_some()
        {
            return None;
        }
        let view = self.views.get(&session.view)?;
        let doc = self.docs.get(view.doc)?;
        let live = doc.version == session.version
            && view.cursor() == session.at
            && !session.shown.is_empty();
        live.then_some(session)
    }

    /// Where the list hangs from: the first character of the run it would
    /// replace, so the names line up under what has been typed towards them.
    pub fn completion_anchor(&self) -> Option<(TabId, usize)> {
        let session = self.completions()?;
        Some((session.view, session.start()))
    }

    /// What a server said could be typed here, turned into the list.
    ///
    /// The reply has already been checked against the version it was asked
    /// about (`lsp_reply`); what is checked here is the *caret*, which can
    /// move without the text changing. A list of names for a word the caret
    /// has walked out of is an answer to a question nobody is asking any more.
    pub(super) fn open_completions(
        &mut self,
        answer: u64,
        ask: &PendingAsk,
        items: Vec<crate::workers::lsp::Completion>,
        incomplete: bool,
        commits: Option<Vec<char>>,
        w: &Workers,
    ) {
        let Some(view) = self.views.get(&ask.view) else {
            return;
        };
        let doc_id = view.doc;
        if view.cursor() != ask.anchor {
            return;
        }
        let separators = self.settings_for(self.syntax_of(doc_id)).word_separators.clone();
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        let caret = ask.anchor.min(doc.len_chars());
        // What each row replaces: the server's own answer where it gave one,
        // and the word the caret is in where it did not. Worked out once for
        // each answer there is, which over thousands of rows is one or two.
        let (line, character) = doc.lsp_position(caret);
        // Moved along by what was typed since it was asked.
        let since = ask.asked.as_ref().map_or(0, |asked| character.saturating_sub(asked.character));
        let mut runs: Vec<completion::Run> = Vec::new();
        for item in &items {
            if runs.iter().any(|run| run.over == item.over) {
                continue;
            }
            let start = item.over.map(|over| doc.char_of_lsp(over.line, over.character));
            let start = start.unwrap_or_else(|| word_at(&doc.text, caret, &separators).0).min(caret);
            let end = item.over.filter(|over| over.end_line == line).map_or(caret, |over| doc.char_of_lsp(line, over.end_character + since));
            runs.push(completion::Run { over: item.over, start, tail: doc.text.slice(caret..end.max(caret)).to_string() });
        }
        let Some(by) = ask.by().cloned() else { return };
        let part = completion::Part { answer, by, rows: items.len(), incomplete, commits };
        let typed = |from: usize| doc.text.slice(from..caret).to_string();
        // Beside what the other servers asked have said, where that is still up.
        let place = self.place_of_server(doc_id, &part.by);
        let (version, window) = (doc.version, self.window_of_view(ask.view));
        let list = window.and_then(|window| self.win_by(window)).and_then(|win| win.completion.as_ref());
        if let Some(list) = list.filter(|list| ask.round != 0 && list.round == ask.round && (list.version, list.at) == (version, caret)) {
            let at = list.parts.iter().filter(|other| self.place_of_server(doc_id, &other.by) < place).count();
            let typed: Vec<(usize, String)> = list.runs.iter().chain(&runs).map(|run| (run.start, typed(run.start))).collect();
            if let Some(list) = window.and_then(|window| self.win_by_mut(window)).and_then(|win| win.completion.as_mut()) {
                let pick = list.picked().map(|row| (list.selected > 0, list.items[row].label.clone()));
                list.add(at, part, items, runs);
                list.refilter(|from| typed.iter().find(|(start, _)| *start == from).map(|(_, typed)| typed.clone()).unwrap_or_default());
                if let Some((true, label)) = pick
                    && let Some(at) = list.shown.iter().position(|row| list.items[*row as usize].label == label)
                {
                    list.selected = at;
                }
            }
            return;
        }
        let mut session = completion::Session {
            view: ask.view,
            doc: doc_id,
            round: ask.round,
            parts: vec![part],
            runs,
            items,
            shown: Vec::new(),
            selected: 0,
            version,
            at: caret,
            answered_at: caret,
            described: HashMap::new(),
        };
        session.refilter(typed);
        let Some(window) = window else { return };
        // Walked while a longer answer was coming: the pick stays on its name.
        let before = self.win_by(window).and_then(|win| win.completion.as_ref());
        let walked = before.filter(|list| list.view == ask.view && (list.version, list.at) == (session.version, caret) && list.selected > 0);
        if let Some(label) = walked.and_then(completion::Session::item).map(|item| &item.label)
            && let Some(at) = session.shown.iter().position(|row| session.items[*row as usize].label == *label)
        {
            session.selected = at;
        }
        // A list with nothing in it is not a list. It is also not a message:
        // the user is typing, and the answer to "nothing matches what you have
        // typed" is the text they are typing.
        let list = Some(session).filter(|session| !session.shown.is_empty());
        self.end_completions(|win| win.id == window, w);
        if let Some(window) = self.win_by_mut(window) {
            window.completion = list;
        }
    }

    /// Whether a question about what could be typed was carried along by the
    /// letters typed after it: it stands on a later character than it asked
    /// about.
    fn typed_past(&self, ask: &PendingAsk) -> bool {
        let Some(asked) = &ask.asked else { return false };
        self.docs
            .get(ask.doc)
            .is_some_and(|doc| doc.lsp_position(ask.anchor.min(doc.len_chars())) != (asked.line, asked.character))
    }

    /// The question already out about this word, carried over the letter just
    /// typed: the answer to the shorter name holds every longer one, so asking
    /// again would only throw away the work done so far. Whether there was one.
    fn carry_question(&mut self, view: TabId, doc: DocId, version: u64, caret: usize) -> bool {
        // One splice, so one caret: a letter at several moves the text above
        // the one asked about as well.
        let out = self.asks.values_mut().filter(|ask| {
            ask.kind == Ask::Complete
                && ask.view == view
                && ask.doc == doc
                && ask.version + 1 == version
                && ask.anchor + 1 == caret
        });
        let mut carried = false;
        for ask in out {
            (ask.version, ask.anchor) = (version, caret);
            carried = true;
        }
        carried
    }

    /// Whether a name in the list that is up goes on from what is typed.
    fn offers_on(&self, typed: impl Fn(usize) -> String) -> bool {
        self.win().completion.as_ref().is_some_and(|list| {
            let begins = |name: &str, typed: &str| name.chars().zip(typed.chars()).filter(|(a, b)| a.eq_ignore_ascii_case(b)).count() == typed.chars().count();
            list.runs.iter().any(|run| {
                let typed = typed(run.start);
                list.items.iter().any(|item| item.over == run.over && begins(&item.filter, &typed))
            })
        })
    }

    /// Take down whatever list this view has up.
    pub(super) fn close_completions_of(&mut self, view: TabId, w: &Workers) {
        self.end_completions(|win| win.completion.as_ref().is_some_and(|list| list.view == view), w);
    }

    /// The one way a list comes down: the pages about its rows go with it.
    pub(super) fn end_completions(&mut self, of: impl Fn(&Window) -> bool, w: &Workers) {
        let ended: Vec<completion::Session> =
            self.windows.iter_mut().filter(|win| of(win)).filter_map(|win| win.completion.take()).collect();
        for page in ended.iter().flat_map(completion::Session::pages) {
            self.close_popup_of(page, w);
            self.release_view(page, w);
        }
    }

    /// Whether what is typed accepts the row in force, which the server says
    /// ends a name: the row goes in, and what was typed after it. Whether that
    /// was all of it.
    ///
    /// Only where some of the name has been typed. A list opened by a `.` picks
    /// a row nobody asked for, and `0..` must stay what it is.
    pub(super) fn commit_completion(&mut self, view: TabId, op: &EditOp, w: &Workers) -> bool {
        if !self.lsp_settings.complete_on_characters {
            return false;
        }
        let typed = match op {
            EditOp::Insert(text) => single_char(text),
            _ => None,
        };
        let (Some(typed), Some(list)) = (typed, self.completions().filter(|list| list.view == view && list.start() < list.at)) else {
            return false;
        };
        let Some(row) = list.item() else { return false };
        let Some(part) = list.picked().and_then(|row| list.part_of(row)) else { return false };
        let able = self.able.get(&part.by).map(|able| &able.commit);
        if !row.commits.as_ref().or(part.commits.as_ref()).or(able).is_some_and(|commits| commits.contains(&typed)) {
            return false;
        }
        // One that brings its brackets has typed this one already.
        let brings = typed == '(' && row.insert.contains('(');
        self.accept(None, !brings, w);
        brings
    }

    /// What an edit means for the list: narrow it, ask again, or open one.
    ///
    /// Called from `edit` for every edit that changed text, which is the only
    /// thing that can change what could be typed here. Three answers, and the
    /// cheapest of them is the common one:
    ///
    /// - **A letter, with a list up:** the rows are scored against the longer
    ///   prefix here. No round trip — that is what makes typing through a list
    ///   cost nothing, and it is why the answer is kept whole rather than as
    ///   the rows that matched when it arrived.
    /// - **A trigger character, or a letter with no list up:** ask. The
    ///   question supersedes any question already out (`lsp_query` cancels
    ///   it), so a fast typist has one in flight, never a queue.
    /// - **Anything else:** the list goes. A space, a bracket, a newline, a
    ///   paste, an undo — none of them is a longer name being typed.
    pub(super) fn refresh_completions(&mut self, view: TabId, op: &EditOp, w: &Workers) {
        // Exactly one character, and typed rather than pasted: a paste is not
        // somebody working towards a name, and text arriving from anywhere but
        // the keyboard has no reason to open a list over the top of it.
        let typed = match op {
            EditOp::Insert(text) => single_char(text),
            _ => None,
        };
        let Some(editor) = self.views.get(&view) else {
            return;
        };
        let doc_id = editor.doc;
        let caret = editor.cursor();
        let separators = self.settings_for(self.syntax_of(doc_id)).word_separators.clone();
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        // The rope, so the borrow of `self` ends here: what follows both reads
        // the text and takes the list down. A clone of a rope is an `Arc`
        // bump, not a copy of the file.
        let (version, caret) = (doc.version, caret.min(doc.len_chars()));
        let text = doc.text.clone();
        let word = |c: char| is_word_char(c, &separators);
        let trigger = typed.is_some_and(|c| {
            self.able_here(view).is_some_and(|able| able.complete.contains(&c))
        });
        // The list that is up, if it is still about this view and this word.
        // Deleting back past where it started is leaving the word it is about.
        let open = self
            .win()
            .completion
            .as_ref()
            .is_some_and(|c| c.view == view && c.doc == doc_id && caret >= c.start());
        if open && !trigger {
            let start = self.win().completion.as_ref().map(|c| c.start()).unwrap_or(0);
            let typed = |from: usize| text.slice(from..caret).to_string();
            // A separator typed since is the word having ended, unless a name
            // on offer has it right there: a property of CSS, a macro of Rust.
            let since = self.win().completion.as_ref().map_or(start, |c| c.at.clamp(start, caret));
            // Taken back past what it answers, it may be missing names; and
            // with nothing left of the word there is nothing to ask about.
            let short = self.win().completion.as_ref().is_some_and(|c| caret < c.answered_at);
            if short && start == caret {
                return self.close_completions_of(view, w);
            }
            let ends = |c: char| !word(c) && (c.is_whitespace() || !self.offers_on(typed));
            if text.slice(since..caret).chars().any(ends) {
                return self.close_completions_of(view, w);
            }
            if let Some(session) = self.win_mut().completion.as_mut() {
                session.refilter(typed);
                session.version = version;
                session.at = caret;
            }
            self.carry_question(view, doc_id, version, caret);
            self.close_popups_of_pages(w);
            // The server said its list was partial, so a longer prefix is a
            // different list and only it knows what is in it. What there is
            // stays up until it says.
            if short || self.win().completion.as_ref().is_some_and(|c| c.incomplete()) {
                return self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Complete) }, w);
            }
            // Narrowed to nothing: the word being typed is not one the server
            // offered, and a list of no rows would hang there saying so.
            if self.win().completion.as_ref().is_some_and(|c| c.shown.is_empty()) {
                self.close_completions_of(view, w);
            }
            return;
        }
        self.close_completions_of(view, w);
        if !self.lsp_settings.complete_while_typing {
            return;
        }
        if !trigger && typed.is_some_and(word) && self.carry_question(view, doc_id, version, caret) {
            return;
        }
        // A character the server asked to hear about (`.`, `::`), or a letter
        // being typed into a word. Not the first letter of every word in a
        // comment: the run has to reach the minimum, which is what stops a
        // list opening on every `a` and `I`.
        let letters = match typed.is_some_and(word) {
            true => caret - word_at(&text, caret, &separators).0,
            false => 0,
        };
        // A number is nobody's name, and Enter after one is a line break.
        let is_number = text.slice(caret - letters..caret).chars().all(|c| c.is_ascii_digit());
        let letters = !is_number && letters >= self.lsp_settings.complete_after_chars.max(1);
        let ours = typed.is_some_and(|c| self.lsp_settings.complete_triggers.iter().any(|t| t.characters.contains(c)));
        let selective = letters && !self.lsp_settings.complete_selector.trim().is_empty();
        if trigger || (letters && !selective) {
            return self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Complete) }, w);
        }
        // What the text is here decides, and only the colourer knows that.
        if ours || selective {
            let ask = crate::state::action::ScopeAsk::Complete { typed: typed.filter(|_| ours), letters };
            self.ask_scope(view, Some(caret), ask, w);
        }
    }

    /// The scope a keystroke was typed into is known: ask for the list if the
    /// selector it is held to names it, and the caret has not moved on.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    pub(super) fn complete_in_scope(
        &mut self,
        doc: DocId,
        version: u64,
        view: TabId,
        at: usize,
        scopes: &[String],
        typed: Option<char>,
        letters: bool,
        w: &Workers,
    ) {
        let current = self.docs.get(doc).map(|d| d.version) == Some(version);
        if !current || self.views.get(&view).map(|v| v.cursor()) != Some(at) {
            return;
        }
        let settings = &self.lsp_settings;
        let by_letters = letters && crate::user::lsp::scope_matches(&settings.complete_selector, scopes);
        let by_trigger = typed.is_some_and(|c| {
            settings
                .complete_triggers
                .iter()
                .any(|t| t.characters.contains(c) && crate::user::lsp::scope_matches(&t.selector, scopes))
        });
        if by_letters || by_trigger {
            self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Complete) }, w);
        }
    }

    /// Type the row in force, at every caret.
    ///
    /// The third rule, and the reason this is not `set_carets` followed by an
    /// insert: a completion is a thing being typed, and everything being typed
    /// goes in everywhere something is being typed. What the list was *asked*
    /// about is the primary caret — one question, one round trip — and what it
    /// answers with lands at all of them.
    ///
    /// It is one undo step, whatever it took: the name, the run it replaced at
    /// each caret, and the `use` line an auto-import brought with it. Ctrl+Z
    /// after accepting a completion has to be the completion, not the import
    /// with the name left behind.
    pub(super) fn accept_completion(&mut self, index: Option<usize>, w: &Workers) {
        self.accept(index, false, w);
    }

    /// `past` leaves the carets after what went in rather than on its first
    /// placeholder, for something typed to follow it.
    fn accept(&mut self, index: Option<usize>, past: bool, w: &Workers) {
        let Some(session) = self.completions() else {
            return;
        };
        let view = session.view;
        let doc_id = session.doc;
        let at = session.at;
        let item = match index {
            Some(row) => session.shown.get(row).map(|i| *i as usize),
            None => session.picked(),
        };
        let found = item.and_then(|row| {
            let item = session.items.get(row)?;
            Some((item, session.run(item)?, session.part_of(row)?))
        });
        let Some((item, run, part)) = found else {
            return;
        };
        let back = at.saturating_sub(run.start);
        let tail = run.tail.clone();
        // A snippet is flattened to its shape, with the first placeholder left
        // selected, everywhere it is written, so the next thing typed replaces it: there are no tab stops
        // here, and `state::completion::flatten` says why.
        let (text, select) = match item.snippet {
            true => completion::flatten(&item.insert),
            false => (item.insert.clone(), Vec::new()),
        };
        let select = if past { Vec::new() } else { select };
        let goes_on = item.goes_on && !past;
        let extra = item.extra.clone();
        let rest = (item.resolvable && extra.is_empty()).then_some((part.answer, part.by.clone(), item.index));
        let separators = self.settings_for(self.syntax_of(doc_id)).word_separators.clone();
        let Some(document) = self.docs.get(doc_id) else {
            return;
        };
        if document.read_only {
            return;
        }
        let before: Vec<Caret> = match self.views.get(&view) {
            Some(editor) => editor.carets().to_vec(),
            None => return,
        };
        // What each caret replaces: the run it has typed towards the name.
        //
        // The primary caret takes the server at its word — `back` is the range
        // it named. Every other caret takes the shorter of that and the word
        // it is actually standing in, so a completion accepted at ten carets
        // can only ever replace less than it was asked to, never eat text at
        // nine of them that nobody was typing over.
        let mut targets: Vec<(usize, usize)> = before
            .iter()
            .map(|caret| {
                let (start, end) = caret.range();
                let run = start - word_at(&document.text, start, &separators).0;
                let back = match start == at {
                    true => back,
                    false => back.min(run),
                };
                (start - back, end)
            })
            .collect();
        // And what the server writes again after it, where that is still there
        // and no other caret's.
        let tail_len = tail.chars().count();
        for caret in 0..targets.len() {
            let end = targets[caret].1 + tail_len;
            let free = targets.get(caret + 1).is_none_or(|(next, _)| end <= *next) && end <= document.len_chars();
            if free && document.text.slice(targets[caret].1..end) == tail.as_str() {
                targets[caret].1 = end;
            }
        }
        // The edits the server wants elsewhere in the file — the `use` line an
        // auto-import needs. In its own coordinates, resolved against the text
        // as it stands now rather than against the version they were computed
        // for: the only thing typed since is the word at the caret, which
        // cannot move a line or a column above it, and a line and a column is
        // what these are written in. One that would land inside what a caret
        // is replacing is dropped — two edits over the same run is a mangled
        // buffer, and this side is the one the user is looking at.
        let elsewhere = document::placed(&document.text, document.line_ending, &extra);
        let refused = elsewhere.is_none();
        let mut ranges: Vec<(usize, usize, String, Option<usize>)> = elsewhere
            .unwrap_or_default()
            .into_iter()
            .map(|(start, end, text)| (start, end, text, None))
            .filter(|(start, end, ..)| !targets.iter().any(|(a, b)| start < b && a < end))
            .collect();
        // Under the line each caret is on.
        let unit = match self.indent_tabs(document) {
            true => "\t".to_string(),
            false => " ".repeat(self.tab_width(document)),
        };
        let typed: Vec<(String, Vec<(usize, usize)>)> = targets
            .iter()
            .map(|(start, _)| {
                let line = document.text.line(document.line_of(*start));
                let margin: String = line.chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
                completion::settle(&text, &select, &margin, &unit, document.line_ending.as_str())
            })
            .collect();
        let own = targets.iter().zip(&typed).enumerate();
        ranges.extend(own.map(|(caret, ((a, b), (text, _)))| (*a, *b, text.clone(), Some(caret))));
        ranges.sort_by_key(|(start, ..)| *start);
        // Where each name lands: past all that goes in before it, an import
        // at the very same place included.
        let mut lands = vec![0; targets.len()];
        let mut shift = 0isize;
        for (start, end, text, caret) in &ranges {
            if let Some(caret) = caret {
                lands[*caret] = start.saturating_add_signed(shift);
            }
            shift += text.chars().count() as isize - (end - start) as isize;
        }
        let mut edits: Vec<Edit> = ranges
            .iter()
            .map(|(start, end, text, _)| Edit {
                start: *start,
                removed: document.text.slice(*start..*end).to_string(),
                inserted: text.clone(),
            })
            .filter(|edit| edit.removed != edit.inserted)
            .collect();
        // Bottom-up from here on, which is the order they are applied in and
        // therefore the order they are recorded in — an undo runs the inverses
        // backwards. It is also the order `map_position` wants: it walks the
        // list applying each edit's shift, so a position must meet the edits
        // *below* it before the ones above have moved it.
        edits.reverse();
        let window = self.window;
        self.end_completions(|win| win.id == window, w);
        // Asked before the server hears of the edit, which is the text the row
        // is about; what it says is put in when it comes. A name typed in full
        // still wants its import.
        let asked = rest.and_then(|(answer, by, index)| self.ask_of_row(view, Ask::Resolve, answer, by, index, w));
        if edits.is_empty() {
            return;
        }
        let Some(document) = self.docs.get_mut(doc_id) else {
            return;
        };
        document.apply_edits(&edits);
        // Where each caret ends up: after what it just typed, or around the
        // placeholder inside it.
        let after: Vec<Caret> = before
            .iter()
            .zip(lands.iter().zip(&typed))
            .flat_map(|(caret, (&start, (text, select)))| {
                let end = text.chars().count();
                let stops = if select.is_empty() { vec![(end, end)] } else { select.clone() };
                stops.into_iter().enumerate().map(move |(nth, (from, to))| Caret {
                    anchor: start + from,
                    cursor: start + to,
                    goal_col: None,
                    primary: caret.primary && nth == 0,
                })
            })
            .collect();
        // Where the primary caret is, which is the one a signature is about.
        let inside_a_call = after.iter().find(|caret| caret.primary).is_some_and(|caret| {
            let (start, _) = caret.range();
            start > 0 && document.text.get_char(start - 1) == Some('(')
        });
        if let Some(editor) = self.views.get_mut(&view) {
            editor.set_carets(after.clone());
        }
        self.follow_edits(Some(view), doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(view, before, after), edits),
            history::Grouping::Alone,
        );
        let state = self.docs.get(doc_id).map(|doc| doc.history.state());
        if let Some(ask) = asked.and_then(|request| self.asks.get_mut(&request)) {
            ask.footing = state.map_or(Footing::Alone, Footing::Accepted);
        }
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
        if refused {
            self.set_status("nothing was imported: the language server's edits overlap");
        }
        // A name that came with its brackets left the caret inside a call.
        if self.lsp_settings.signature_while_typing && inside_a_call {
            self.ask_signature(view, w);
        }
        if goes_on && self.lsp_settings.complete_while_typing {
            self.lsp_query(view, Question { auto: true, ..Question::about(Ask::Complete) }, w);
        }
    }

    /// Ask more about one row of the list `answer` was: what it is, or what
    /// accepting it does elsewhere in the file, which is its import. Most
    /// servers work that out for one row and not for the list.
    fn ask_of_row(&mut self, view: TabId, kind: Ask, answer: u64, by: Key, index: usize, w: &Workers) -> Option<u64> {
        let editor = self.views.get(&view)?;
        let doc = editor.doc;
        let asked = popup::Asked { by: by.clone(), ..self.asked_about(doc, editor.cursor())? };
        let version = self.docs.get(doc).filter(|doc| doc.is_told())?.version;
        let path = asked.path.clone();
        let footing = Footing::Row { answer, index };
        let request = self.file(PendingAsk { footing, auto: true, asked: Some(asked), ..PendingAsk::new(kind, view, 0, doc, version) });
        w.lsp.resolve(request, kind, answer, index, path, by);
        Some(request)
    }

    /// Find out what the row the pick rests on is. One question at a time: the
    /// pick has left the row before.
    pub(super) fn describe_completion(&mut self, view: TabId, index: usize, w: &Workers) {
        let Some(session) = self.completions().filter(|session| session.view == view) else { return };
        let Some(row) = session.items.get(index).filter(|_| !session.described.contains_key(&index)) else { return };
        let Some((answer, by)) = session.part_of(index).map(|part| (part.answer, part.by.clone())) else { return };
        let sent = row.index;
        // What the list says of it already is all there is.
        if !row.documented && !row.resolvable {
            return self.keep_description(answer, sent, None, w);
        }
        self.call_off(|_, ask| ask.kind == Ask::Describe && ask.view == view, w);
        self.ask_of_row(view, Ask::Describe, answer, by, sent, w);
    }

    fn completion_described(&mut self, ask: &PendingAsk, reply: LspReply, w: &Workers) {
        let Footing::Row { answer, index } = ask.footing else { return };
        let markdown = match reply {
            LspReply::Described(markdown) => Some(markdown),
            _ => None,
        };
        let language = self.language_of(ask);
        let width = self.lsp_settings.popup_code_width;
        let rendered = markdown.map(|markdown| crate::syntax::markdown::render(&markdown, language, Some(width)));
        let said = rendered.filter(|rendered| !rendered.text.trim().is_empty());
        let page = said.map(|said| Document::rendered(ask.kind.label().to_string(), said, language));
        self.keep_description(answer, index, page, w);
    }

    /// File what a row is, under the list it is in, if that is still up.
    /// `sent` is its place in what the server sent.
    fn keep_description(&mut self, answer: u64, sent: usize, page: Option<Document>, w: &Workers) {
        let of = |win: &Window| {
            Some((win.id, win.completion.as_ref()?.row_of(answer, sent)?))
        };
        let Some((window, row)) = self.windows.iter().find_map(of) else { return };
        let page = page.map(|page| {
            let doc = self.docs.insert(page);
            let mut view = self.new_view(doc);
            // As a hover is: the prose wraps in the box, and nothing is beside it.
            view.prefs = composed_prefs(true);
            let id = self.next_tab();
            self.views.insert(id, view);
            (id, doc)
        });
        if let Some(list) = self.win_by_mut(window).and_then(|win| win.completion.as_mut()) {
            list.described.insert(row, page.map(|(id, _)| id));
        }
        if let Some((_, doc)) = page {
            self.request_highlight(doc, w);
        }
    }

    /// The import of a completion accepted a moment ago.
    ///
    /// Written for the text before the name went in, so it is good where that
    /// text still stands: above the first line changed since, up to its start.
    /// Part of the same undo step while nothing else has happened to the file.
    fn complete_the_rest(&mut self, ask: &PendingAsk, reply: LspReply, w: &Workers) {
        let spans = match reply {
            LspReply::Resolved(spans) => spans,
            LspReply::Failed(why) => return self.set_status(format!("nothing was imported: {why}")),
            _ => return,
        };
        let Some(doc) = self.docs.get(ask.doc).filter(|_| !spans.is_empty()) else { return };
        let changed = doc.changed_since(ask.version);
        let stands = |span: &crate::workers::lsp::Span| {
            changed.is_some_and(|line| (span.end_line, span.end_character) <= (line, 0))
        };
        if !spans.iter().all(|(span, _)| stands(span)) {
            return self.set_status("nothing was imported: the text moved on first");
        }
        let step = match ask.footing {
            Footing::Accepted(state) => Some(state),
            _ => None,
        };
        // Taken back before its import came: there is nothing to import for.
        if step.is_some_and(|step| !doc.history.stands(step)) {
            return;
        }
        self.apply_spans(ask.doc, &spans, step, w);
    }

    /// The complaint at a position on its own, as the popup a hover is.
    ///
    /// A squiggle is a thing said about a word, and it is said in the popup —
    /// never in a tooltip beside it. So every way a hover can come back with
    /// nothing ends here: no server for this language, none installed, a
    /// server that answered `null`, one that failed, a word in an answer that
    /// links nowhere. The mark the user is pointing at has something to say
    /// even when the server does not.
    ///
    /// Whether there was anything to say, so a caller can fall back to the
    /// status line for the case where there is not.
    pub(super) fn complain_at(&mut self, view: TabId, at: usize, auto: bool, w: &Workers) -> bool {
        let Some(doc) = self.views.get(&view).map(|v| v.doc) else {
            return false;
        };
        let Some(document) = self.docs.get(doc) else {
            return false;
        };
        let anchor = at.min(document.len_chars());
        let version = document.version;
        if document.diagnostics_at(anchor).is_empty() {
            return false;
        }
        let ask = PendingAsk { auto, ..PendingAsk::new(Ask::Hover, view, anchor, doc, version) };
        self.open_hover(ask, String::new(), None, w);
        true
    }

    /// Nothing came back about the word under the pointer.
    ///
    /// Said only when the user asked. A hover the *pointer* asked for is one
    /// the user did not: the answer is usually nothing at all, and reporting it
    /// throws away whatever the status line was actually saying — a save, a
    /// search count — every time the pointer comes to rest anywhere.
    pub(super) fn nothing_to_say(&mut self, ask: &PendingAsk) {
        if !ask.auto {
            self.set_status(format!("no {} found", ask.kind.label()));
        }
    }
}

impl AppState {
    pub(super) fn on_lsp_query(&mut self, view: TabId, kind: Ask, at: Option<usize>, auto: bool, w: &Workers) {
                // What this kind of question needs beyond the position, worked
                // out from the view it is about: what is selected, and how the
                // file is indented. The command that resolved to this knows
                // none of that, and should not have to.
                let detail = self.ask_detail(view, kind, at);
                self.lsp_query(
                    view,
                    Question { at, auto, detail, ..Question::about(kind) },
                    w,
                )
    }

    /// A document is coloured as a syntax: where its name did not say what it
    /// is, or another was chosen for it, that is whose servers it has.
    fn colour_as(&mut self, doc: DocId, syntax: std::sync::Arc<str>, rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>, w: &Workers) {
        let is_chosen = self.syntax_choice_for(doc).is_some();
        let Some(document) = self.docs.get_mut(doc) else { return };
        let is_same = document.syntax.as_deref() == Some(&*syntax);
        let found = Language::of_syntax(&syntax);
        let tells = document.language == Language::PlainText || is_chosen && self.servers.serves(found);
        let was = document.spoken();
        document.colour_as(syntax, rules, tells.then_some(found));
        let is_another = document.spoken() != was;
        if is_another {
            self.withdraw(doc, w);
        }
        if !is_same || is_another {
            self.announce_if_shown(doc, w);
        }
    }

    pub(super) fn coloured_so_far(&mut self, doc: DocId, version: u64, syntax: Option<std::sync::Arc<str>>, rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>, map: crate::syntax::HighlightMap, w: &Workers) {
                // On the way, and only where it takes nothing away: colours a
                // version behind stay up over the lines it has not reached.
                let wanted = self.lines_looked_at(doc);
                if self.docs.get(doc).is_none_or(|document| document.highlights.overlaps(&map)) {
                    return;
                }
                if let Some(syntax) = syntax {
                    self.colour_as(doc, syntax, rules, w);
                }
                if let Some(document) = self.docs.get_mut(doc) {
                    document.highlights.accept_beside(version, map, &wanted);
                    self.paint_highlights(doc);
                }
    }

    pub(super) fn coloured(&mut self, doc: DocId, version: u64, syntax: Option<std::sync::Arc<str>>, rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>, map: crate::syntax::HighlightMap, w: &Workers) {
                let mut redispatch = false;
                if let Some(syntax) = syntax {
                    self.colour_as(doc, syntax, rules, w);
                }
                let wanted = self.lines_looked_at(doc);
                if let Some(document) = self.docs.get_mut(doc) {
                    document.highlights.accept_beside(version, map, &wanted);
                    document.highlights.inflight = false;
                    if document.highlights.dirty {
                        document.highlights.dirty = false;
                        redispatch = true;
                    }
                }
                // What the map says each run *is*, turned into what it looks
                // like under the colours each window is wearing. Here rather
                // than while painting: a frame is not the place to run a
                // scheme's selectors over a scope stack.
                self.paint_highlights(doc);
                if redispatch {
                    self.request_highlight(doc, w);
                } else {
                    // The prose to check is a run of the map that just
                    // arrived, so the check rides on the colours rather than
                    // parsing the window a second time.
                    self.request_corrections(doc, w);
                }
    }

    pub(super) fn syntax_named(&mut self, doc: DocId, syntax: std::sync::Arc<str>, rules: std::sync::Arc<crate::syntax::SyntaxRules>, walking: bool, w: &Workers) {
                let mut redispatch = false;
                self.colour_as(doc, syntax, Some(rules), w);
                if let Some(document) = self.docs.get_mut(doc) {
                    // Nothing to follow: this was the answer, and the request
                    // is done with.
                    if !walking {
                        document.highlights.inflight = false;
                        redispatch = std::mem::take(&mut document.highlights.dirty);
                    }
                }
                if redispatch {
                    self.request_highlight(doc, w);
                }
    }

    pub(super) fn diagnostics(&mut self, by: &crate::workers::lsp::Key, path: PathBuf, version: Option<u64>, said: document::Channel, mut items: Vec<document::Diagnostic>) {
                // Whose word it is, where several have theirs about the file and
                // this one does not say.
                if self.doc_by_path(&path).and_then(|id| self.docs.get(id)).is_some_and(|doc| doc.servers.len() > 1) {
                    let name = self.name_of_server(by);
                    for item in &mut items {
                        item.source.get_or_insert_with(|| name.clone());
                    }
                }
                // Not once the file has left that server: one on its way then
                // would never be taken back.
                if let Some(id) = self.doc_by_path(&path)
                    && let Some(doc) = self.docs.get_mut(id).filter(|doc| doc.is_served_by(by)) {
                        // The version the server was talking about, when it
                        // said: `Derived` then drops the answer that lost a
                        // race — a publish for text three keystrokes ago
                        // arriving after one for the text on screen used to
                        // replace it, and paint the older marks.
                        //
                        // A server that says nothing gets the benefit of the
                        // doubt, as it always has: for those, the newest
                        // publish is the best answer there is.
                        doc.accept_diagnostics(&by.0, version.unwrap_or(doc.version), said, items);
                        self.take_back(&path, by);
                    } else if items.is_empty() {
                        // Only its own words are its to take back.
                        self.take_back(&path, by);
                    } else if said == document::Channel::Pushed && !self.is_of_a_host(&path) {
                        // Not of a block of code in Markdown: half of an
                        // example is no mistake.
                        self.elsewhere.entry(path).or_default().insert(by.clone(), items);
                    }
    }

    /// Forget what a server said of a file it was not told of.
    pub(super) fn take_back(&mut self, path: &Path, by: &Key) {
        if let Some(said) = self.elsewhere.get_mut(path) {
            said.remove(by);
            if said.is_empty() {
                self.elsewhere.remove(path);
            }
        }
    }

    /// Only where there is something to report. A report about nothing
    /// would be an empty box over the word the pointer happened to be
    /// on when the chord was pressed.
    pub(super) fn show_report(&mut self, view: TabId, at: usize, pointer: Option<(f32, f32)>, w: &Workers) {
                if self.correction(view, at).is_some() {
                    if let Some(window) = self.window_of_view(view) {
                        self.window = window;
                    }
                    self.win_mut().report = Some(crate::state::popup::Report {
                        view,
                        at,
                        scopes: Vec::new(),
                        pointer,
                    });
                    // And what the word is standing inside of, asked now
                    // rather than on the click: "Disable Scope" offers the
                    // terms by name, and a menu is filled on the frame the
                    // click opens it. One request per box opened — never one
                    // per mark on screen.
                    self.ask_scope(view, Some(at), crate::state::action::ScopeAsk::ProseScopes, w);
                }
    }

    pub(super) fn toggle_language_tool(&mut self, w: &Workers) {
                let mut config = (*self.language_tool).clone();
                config.enabled = !config.enabled;
                let on = config.enabled;
                self.set_language_tool(config, w);
                self.save_language_tool(w);
                self.set_status(match on {
                    true => "language tool: on".to_string(),
                    false => "language tool: off".to_string(),
                });
    }

    pub(super) fn ignore_word(&mut self, view: TabId, at: usize, w: &Workers) {
                self.win_mut().report = None;
                let word = self
                    .correction_for(view, at)
                    .map(|(_, c)| c.text.trim().to_string())
                    .filter(|word| !word.is_empty());
                if let Some(word) = word {
                    let mut config = (*self.language_tool).clone();
                    if !config.ignores_word(&word) {
                        config.ignored_words.push(word.clone());
                    }
                    self.set_language_tool(config, w);
                    self.save_ignored_words(w);
                    self.set_status(format!("ignoring {word:?}"));
                }
    }

    pub(super) fn toggle_file_checked(&mut self, view: TabId, w: &Workers) {
                self.win_mut().report = None;
                let path = self.doc_of(view)
                    .and_then(|d| d.path.clone());
                // A buffer with no file has no name to write down; there is
                // nothing to remember it by and nothing to put in the file.
                let Some(path) = path else {
                    self.set_status("this buffer has no file to skip");
                    return;
                };
                let mut config = (*self.language_tool).clone();
                config.toggle_file(&path);
                let skipped = config.skips_file(&path);
                self.set_language_tool(config, w);
                self.save_skipped_files(w);
                self.set_status(match skipped {
                    true => format!("not checking {}", path.display()),
                    false => format!("checking {}", path.display()),
                });
    }

    pub(super) fn toggle_syntax_checked(&mut self, view: TabId, w: &Workers) {
                self.win_mut().report = None;
                // The syntax that coloured it, which is the name the entry is
                // written under. A document nothing has coloured yet has no
                // name to give, and there is nothing to write down for it.
                let syntax = self.doc_of(view)
                    .and_then(|d| d.syntax.clone());
                let Some(syntax) = syntax else {
                    self.set_status("nothing has coloured this buffer yet");
                    return;
                };
                let mut config = (*self.language_tool).clone();
                config.toggle_syntax(&syntax);
                let checked = config.checks_syntax(Some(&syntax));
                self.set_language_tool(config, w);
                self.save_language_tool(w);
                self.set_status(match checked {
                    true => format!("checking {syntax}"),
                    false => format!("not checking {syntax}"),
                });
    }

    pub(super) fn ignore_rule(&mut self, view: TabId, at: usize, w: &Workers) {
                self.win_mut().report = None;
                let rule = self
                    .correction_for(view, at)
                    .map(|(_, c)| c.rule.clone())
                    .filter(|rule| !rule.is_empty());
                if let Some(rule) = rule {
                    let mut config = (*self.language_tool).clone();
                    if !config.disabled_rules.contains(&rule) {
                        config.disabled_rules.push(rule.clone());
                    }
                    self.set_language_tool(config, w);
                    self.save_language_tool(w);
                    self.set_status(format!("rule {rule} off"));
                }
    }

    /// Ask what a server would draw on the lines on screen.
    pub(super) fn decorate(&mut self, view: TabId, kind: Ask, lines: (usize, usize), w: &Workers) {
        let Some(doc) = self.doc_of(view) else { return };
        let last = doc.len_lines().saturating_sub(1);
        let (line, character) = (lines.0.min(last), 0);
        let (end_line, end_character) = match lines.1 > last {
            true => doc.lsp_position(doc.len_chars()),
            false => (lines.1, 0),
        };
        let run = crate::workers::lsp::Span { line, character, end_line, end_character };
        self.lsp_query(view, Question { auto: true, detail: Detail::Run(run), ..Question::about(kind) }, w);
    }

    /// Hints as the ends of lines say them: `name: Type`, the name read off
    /// the text the hint follows.
    fn keep_hints(&mut self, ask: &PendingAsk, hints: Vec<crate::workers::lsp::Hint>) {
        let Some(doc) = self.docs.get(ask.doc) else { return };
        let separators = &self.settings_for(doc.syntax.as_deref()).word_separators;
        let kept = hints
            .into_iter()
            .map(|hint| {
                let at = doc.char_of_lsp(hint.line, hint.character);
                let (start, _) = word_at(&doc.text, at, separators);
                (at, format!("{}{}", doc.text.slice(start.min(at)..at), hint.label).trim_start().to_string())
            })
            .collect();
        if let Some(view) = self.views.get_mut(&ask.view) {
            view.hints = kept;
        }
    }

    fn keep_tokens(&mut self, ask: &PendingAsk, tokens: Vec<crate::workers::lsp::Token>) {
        let Some(doc) = self.docs.get(ask.doc) else { return };
        let kept = tokens
            .into_iter()
            .map(|token| tab::Meant {
                start: doc.char_of_lsp(token.line, token.character),
                end: doc.char_of_lsp(token.line, token.character + token.length),
                scope: token.scope,
            })
            .filter(|meant| meant.end > meant.start)
            .collect();
        if let Some(view) = self.views.get_mut(&ask.view) {
            view.meant = kept;
        }
    }

    /// Take a document off the server it was announced to, with everything that
    /// server said about it, in the text and over it.
    pub(super) fn withdraw(&mut self, id: DocId, w: &Workers) {
        if let Some(doc) = self.docs.get_mut(id) {
            doc.withdraw(w);
        }
        self.undecorate(&[id]);
    }

    /// Put a question about what is drawn again, a few times at most.
    fn ask_later(&mut self, view: TabId, kind: Ask) {
        if let Some(view) = self.views.get_mut(&view) {
            view.decorated.turned_away(kind);
        }
    }

    /// Have what is drawn by these servers asked for again in the documents
    /// they have, but for the one they just heard of.
    pub(super) fn heard_beside(&mut self, of: DocId, servers: &[Key]) {
        for (id, doc) in self.docs.iter_mut() {
            if id != of && servers.iter().any(|by| doc.is_served_by(by)) {
                doc.beside += 1;
            }
        }
    }

    /// The same for files that changed on disk, where the project of a server
    /// has them and it reads their language.
    pub(super) fn heard_on_disk(&mut self, touched: &[(PathBuf, crate::workers::lsp::Touch)]) {
        let keys: HashSet<Key> = self.docs.values().flat_map(|doc| doc.servers.iter().cloned()).collect();
        if keys.is_empty() {
            return;
        }
        let touched: Vec<(&Path, Language)> = touched.iter().map(|(path, _)| (path.as_path(), Language::from_path(path))).collect();
        let reads = |by: &Key| {
            let languages: HashSet<Language> = self.servers.languages(&by.0).collect();
            by.1.as_ref().is_some_and(|root| touched.iter().any(|(path, language)| languages.contains(language) && path.starts_with(root)))
        };
        let heard: HashSet<Key> = keys.into_iter().filter(reads).collect();
        for doc in self.docs.values_mut() {
            doc.beside += u64::from(doc.servers.iter().any(|by| heard.contains(by)));
        }
    }

    /// Drop what a server drew over these documents, and have whichever they
    /// go to next asked.
    pub(super) fn undecorate(&mut self, docs: &[DocId]) {
        self.decoration_epoch += 1;
        for id in docs {
            if let Some(doc) = self.docs.get_mut(*id) {
                doc.blocks.clear();
                doc.tints.clear();
            }
        }
        for view in self.views.values_mut().filter(|view| docs.contains(&view.doc)) {
            view.hints.clear();
            view.meant.clear();
        }
    }

    /// Take a document off one of its servers.
    pub(super) fn leave_server(&mut self, id: DocId, by: &Key, w: &Workers) {
        if let Some(doc) = self.docs.get_mut(id) {
            doc.leave(by, w);
        }
        self.undecorate(&[id]);
    }

    /// Nobody took the announcement: the next question makes it again.
    pub(super) fn lsp_not_opened(&mut self, by: &Key, path: &Path) {
        if let Some(doc) = self.doc_by_path(path).and_then(|id| self.docs.get_mut(id)) {
            doc.unannounced(by);
        } else if let Some(doc) = self.host_of(path).and_then(|id| self.docs.get_mut(id)) {
            doc.embedded = None;
        }
    }

    pub(super) fn lsp_server_lost(&mut self, by: &Key, reopen: bool, w: &Workers) {
                // The server that knew about these documents is gone, so they
                // are not announced to it any more — say so first, or
                // `notify_lsp_open` would take them for already announced and
                // the replacement would never hear of them.
                //
                // Bounded by the documents that are open, per the fourth rule:
                // a crash never walks the project.
                for doc in self.docs.values_mut() {
                    doc.embedded.take_if(|told| told.by == *by);
                }
                // Its squiggles go too: they were its opinion of a file it no
                // longer has.
                let lost: Vec<DocId> = self.docs.iter_mut().filter_map(|(id, doc)| doc.unannounced(by).then_some(id)).collect();
                self.undecorate(&lost);
                if reopen {
                    // Stopped by name or given up on, it is brought back: that
                    // is what its restart is.
                    if matches!(self.lsp_status(by), LspStatus::Stopped | LspStatus::Failed(_)) {
                        self.lsp.remove(by);
                    }
                    // And the files of this server that were not announced to it
                    // — its last process gave up on them — come back with it.
                    let idle: Vec<DocId> = self
                        .docs
                        .iter()
                        .filter(|(id, d)| d.path.is_some() && !lost.contains(id) && self.servers_of(d).contains(by))
                        .map(|(id, _)| id)
                        .collect();
                    for id in lost.into_iter().chain(idle) {
                        self.announce_if_shown(id, w);
                    }
                }
    }
}

impl PendingAsk {
    /// The server that was asked.
    pub(super) fn by(&self) -> Option<&Key> {
        self.asked.as_ref().map(|asked| &asked.by)
    }

    /// The step of a save this is, where one waits on it.
    pub(super) fn step(&self) -> Step {
        (self.kind, self.by().cloned())
    }

    /// The project whose server was asked.
    fn root(&self) -> Root {
        self.by()?.1.clone()
    }
}


