//! Sublime-syntax highlighting of the visible window, off the UI thread.
//!
//! A `.sublime-syntax` is a line-oriented state machine: what line *n* looks
//! like depends only on the state line *n-1* left behind. That is what makes
//! this cheap. The worker keeps a checkpoint of that state every
//! [`STRIDE`] lines, so colouring a window means resuming from the nearest
//! checkpoint below it and running forward — at most a stride of lines nobody
//! can see, then the rows that are on screen.
//!
//! So scrolling costs a stride plus a viewport no matter how long the file is,
//! and an edit less: the last window is kept line by line with the state
//! before each line, so a pass reads the edited lines and stops once its state
//! is the one the line below was read from (`DocCache::reuse`). Nothing here is ever proportional to the
//! document; the one exception is the *first* jump into a region no checkpoint
//! covers yet, which has to run the machine down to it. That is inherent to a
//! line-state machine — there is no way to know what line 40,000 is inside of
//! without reading what came before — and it is paid once, off the UI thread,
//! because the checkpoints it lays down on the way stay.
//!
//! Between an edit and the reply the editor draws slightly stale colors for a
//! frame or two: exactly the staleness the derived layer exists to absorb.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use syntect::parsing::{LineOps, PackedLineOutput, ParseState, ScopeStack, ScopeStackOp};

use crate::state::action::Action;
use crate::state::progress::{Reporter, Work};
use crate::state::document::{DocId, BYTE_ORDER_MARK};
use crate::syntax::blocks::{self, Blocks, Marker, Marks, Open};
use crate::syntax::embed::{self, Carry, Embeds, Read, Reader, Role};
use crate::syntax::sublime::{Colorer, Proser, Resolved, Scopes, Syntaxes};
use crate::syntax::{Colored, Comments, HighlightMap, Inline, Language, Prose, Segment, SyntaxRules, Span};
use syntect::parsing::Scope;

/// Lines between saved parse states. Small enough that an edit re-runs a
/// trivial amount of text, large enough that a long file's checkpoints stay a
/// rounding error against the rope itself.
const STRIDE: usize = 128;

/// Rows added above and below the window that was asked for, so scrolling by a
/// line or two is answered by the map already in hand rather than by a round
/// trip to the worker.
const MARGIN: usize = 64;

/// Characters coloured past the furthest one the editor draws, when a line is
/// cut there: scrolling a little further along it is answered by the map in
/// hand, and going further goes on from where this stopped (`DocCache::mid`).
const REACH_MARGIN: usize = 4096;

/// How long one pass may hold the thread before it hands it back.
///
/// This worker serves every document, and the cost of a line is not bounded
/// by anything a line count can say: a minified file is a few hundred lines,
/// some of them a quarter of a megabyte, and its first window took seconds.
/// Counting lines let that be one piece of work, and a small file opened
/// beside it waited the whole of it. So a pass is measured by the clock —
/// between lines, and between tokens inside a long one — and when it runs
/// over it stops with everything it has (a [`Walk`]) and goes on later from
/// exactly there. What another document waits is a slice, or the one regex
/// search in progress when it ran out, which nothing can cut.
const SLICE: std::time::Duration = std::time::Duration::from_millis(8);

/// How badly the answer is wanted, which is the same question as where the
/// document is on screen.
///
/// The worker serves every document in the program, and they are not worth the
/// same: the file the user is looking at while they type is the one whose
/// colours are late, and a file showing in a window behind it can wait the
/// millisecond a viewport costs. Nothing here decides *whether* a document is
/// coloured — the state layer does not ask at all for one nobody is showing —
/// only which of the ones that were asked for goes first.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Priority {
    /// A view in the window the user is in.
    Front,
    /// A view in another window: on screen, so it is answered, but never ahead
    /// of the window being worked in.
    Behind,
}

#[derive(Clone)]
pub struct HighlightRequest {
    pub doc: DocId,
    pub version: u64,
    pub language: Language,
    /// What the document is called on disk, when it is a file: the extension
    /// is how a language the `Language` menu never heard of still gets a
    /// syntax.
    pub path: Option<PathBuf>,
    /// A syntax named outright — from the status bar's menu, for this file, or
    /// from the pin on its extension. Resolved by the state layer, because that
    /// is where both of those live; the worker only obeys it.
    pub syntax_choice: Option<std::sync::Arc<str>>,
    pub text: Rope,
    /// What changed since the last request of either kind for this document.
    /// Applied the moment it arrives, in the order requests are sent.
    pub dirty: Dirty,
    /// Lines the editor wants coloured, end exclusive.
    pub window: (usize, usize),
    /// How far into a line, in characters, the editor draws any line of the
    /// window. A line longer than that is read only so far when nothing asked
    /// for lies below it: a minified file is one line of megabytes, and
    /// colouring the screenful at its start cost all of them.
    pub reach: usize,
    /// Which scopes hold prose, and which of them are not prose after all —
    /// `scopes` and `skip_scopes` from `language-tool.json`, one selector each.
    /// Empty when the prose checker is off, and then nothing here does any
    /// extra work at all.
    pub prose_scopes: String,
    pub skip_scopes: String,
    /// The syntaxes whose prose is checked — `syntaxes` from
    /// `language-tool.json`. Matched here, against the syntax this pass
    /// resolves, because the state layer does not know it yet on a document's
    /// first request, and guessing cost a second walk of the window.
    pub prose_syntaxes: Vec<String>,
    /// The state layer already draws exact colours and swatches for this
    /// window — kept from the last run — and wants only the syntax's name and
    /// rules now. They are
    /// answered on arrival (`Action::SyntaxNamed`), and the walk, which only
    /// adds prose, swatches and checkpoints, waits for a thread with nothing
    /// on screen to do.
    pub drawn: bool,
    /// Which scopes hold a colour worth drawing a swatch under —
    /// `color_scopes` from `settings.json`. Empty when no window in the
    /// program is showing swatches, and then nothing here does any extra work
    /// at all.
    pub color_scopes: String,
    /// Line runs with a syntax of their own. Empty for a file, which is one
    /// language throughout; non-empty only for a composed document, where each
    /// run is parsed separately and the maps are stacked back up.
    pub segments: Vec<Segment>,
    /// What is read as embedded code (`Settings::embeds`).
    pub embeds: Embeds,
    /// How wide a tab is, which says what lines head a block (`state::fold`).
    pub tab_width: usize,
}

/// Which lines of a document changed since the colourer was last sent it.
///
/// A checkpoint at or before `from` is still true. One past every change, at
/// `to` or later, describes text that only moved by `delta` lines, so it is
/// kept as a candidate: the walk compares its own state there, and when the
/// two agree, every candidate below is true again and nothing under the edit
/// is read twice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dirty {
    /// The first line whose text changed.
    pub from: usize,
    /// The first line past every change, in the text as it is now. `usize::MAX`
    /// when that is not known, and then nothing below `from` is kept.
    pub to: usize,
    /// How many lines the text gained since, or lost when negative.
    pub delta: isize,
}

impl Dirty {
    pub const CLEAN: Dirty = Dirty {
        from: usize::MAX,
        to: 0,
        delta: 0,
    };

    /// The whole text, as a document arrives.
    pub const ALL: Dirty = Dirty {
        from: 0,
        to: usize::MAX,
        delta: 0,
    };

    /// Everything from `line` on, as though it had all been retyped.
    pub fn everything_from(&mut self, line: usize) {
        self.from = self.from.min(line);
        self.to = usize::MAX;
    }

    /// A splice starting on `line` that took away `removed` newlines and put in
    /// `added`.
    pub fn edited(&mut self, line: usize, removed: usize, added: usize) {
        let shift = added as isize - removed as isize;
        let to = match self.to {
            usize::MAX => usize::MAX,
            to if to > line + removed => to.saturating_add_signed(shift),
            to => to,
        };
        self.to = to.max(line.saturating_add(added + 1));
        self.from = self.from.min(line);
        self.delta += shift;
    }

    /// Where the line that was `line` before these changes is now, if it and
    /// everything after it are untouched.
    fn moved(&self, line: usize) -> Option<usize> {
        if self.to == usize::MAX {
            return None;
        }
        line.checked_add_signed(self.delta).filter(|now| *now >= self.to)
    }
}

#[derive(Clone)]
pub struct HighlightHandle {
    tx: Sender<Message>,
}

/// "What is the caret inside of?" — the scope stack a `.sublime-syntax` has
/// built up at one character, which is the name every colour in the editor is
/// ultimately decided from.
///
/// It is a highlight request with a character instead of a window, and it is
/// answered the same way: resume from the nearest checkpoint, run forward. The
/// checkpoints the colourer already laid down are what make it cheap, which is
/// also why it belongs on this worker rather than in a parser of its own.
pub struct ScopeRequest {
    pub doc: DocId,
    pub version: u64,
    pub view: crate::state::tab::TabId,
    pub language: Language,
    pub path: Option<PathBuf>,
    pub syntax_choice: Option<std::sync::Arc<str>>,
    pub text: Rope,
    /// Same meaning as a highlight request's, and taken the same way: each edit
    /// reaches the worker once, with whichever request goes first.
    pub dirty: Dirty,
    /// Character offset in the document — where the caret is.
    pub at: usize,
    /// The highlight request's, so asking where a caret is never throws away
    /// the checkpoints colouring laid.
    pub embeds: Embeds,
    /// What the answer is for. The worker does the same work either way; it
    /// carries it back so the reply knows which question it is answering.
    pub ask: crate::state::action::ScopeAsk,
}

enum Message {
    Request(Box<HighlightRequest>),
    Scope(Box<ScopeRequest>),
    Fold(Box<FoldRequest>),
    Strings(Box<StringsRequest>),
    Drop(DocId),
    /// The definitions on disk changed. Rebuild the set and forget every
    /// checkpoint: they were produced by syntaxes that may no longer exist.
    Reload,
    /// Every document on screen, and where. Sent when it changes; a document
    /// not in it is not on screen, and its work waits until it is.
    Showing(HashMap<DocId, Priority>),
    /// The syntaxes to keep ready whether or not anything open is in them, by
    /// name (`warm_syntaxes` in `editor.json`).
    Keep(Vec<String>),
}

impl HighlightHandle {
    pub fn request(&self, req: HighlightRequest) {
        let _ = self.tx.send(Message::Request(Box::new(req)));
    }
    pub fn scope(&self, req: ScopeRequest) {
        let _ = self.tx.send(Message::Scope(Box::new(req)));
    }
    pub fn fold(&self, req: FoldRequest) {
        let _ = self.tx.send(Message::Fold(Box::new(req)));
    }
    pub fn strings(&self, req: StringsRequest) {
        let _ = self.tx.send(Message::Strings(Box::new(req)));
    }
    pub fn drop_doc(&self, doc: DocId) {
        let _ = self.tx.send(Message::Drop(doc));
    }
    /// Re-read the syntax definitions, including the user's own.
    pub fn reload(&self) {
        let _ = self.tx.send(Message::Reload);
    }
    pub fn showing(&self, shown: HashMap<DocId, Priority>) {
        let _ = self.tx.send(Message::Showing(shown));
    }
    pub fn keep(&self, names: Vec<String>) {
        let _ = self.tx.send(Message::Keep(names));
    }
}

/// The syntaxes kept ready: what was asked for by name, what those names came
/// to in the set at hand, and which of them still wait to be warmed.
#[derive(Default)]
struct Kept {
    names: Vec<String>,
    indices: Vec<usize>,
    cold: Vec<usize>,
}

impl Kept {
    /// Resolve the names against `syntaxes`, and queue every one of them to be
    /// warmed: asked again after the set is rebuilt, and when the names change.
    fn resolve(&mut self, syntaxes: &Syntaxes) {
        self.indices = self.names.iter().filter_map(|name| syntaxes.index_by_name(name)).collect();
        self.cold = self.indices.clone();
    }
}

pub fn spawn(actions: Sender<Action>) -> HighlightHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    crate::workers::start("highlight-worker", move || run(rx, actions));
    HighlightHandle { tx }
}

/// The parse state as it stood *before* a line, and the scope stack with it.
#[derive(Clone)]
struct Checkpoint {
    /// The line this is the state *before*.
    line: usize,
    state: ParseState,
    stack: ScopeStack,
    /// How far the text has moved under the state since it was taken. The
    /// parser numbers the lines a `fail` re-reads by its own count, which an
    /// edit above leaves this far behind the document.
    shift: isize,
    /// The embedded code this line is inside, as its language has read it so far.
    inner: Carry,
}

impl Checkpoint {
    /// The state before the first line.
    fn top(syntax: &syntect::parsing::SyntaxReference) -> Checkpoint {
        Checkpoint {
            line: 0,
            state: embed::parser(syntax),
            stack: ScopeStack::new(),
            shift: 0,
            inner: Carry::default(),
        }
    }

    /// Whether a walk in this state reads every line below the way the one
    /// that laid this did.
    fn agrees(&self, state: &ParseState, stack: &ScopeStack, inner: &Carry) -> bool {
        self.stack == *stack && state.is_equivalent_to(&self.state) && self.inner.same(inner)
    }
}

/// A checkpoint from before an edit, not yet known to hold.
struct Candidate {
    at: Checkpoint,
    /// Whether it holds as soon as the one before it does: nothing between the
    /// two was edited since they were laid.
    follows: bool,
}

/// One line of the last window coloured: the state before it and what it came
/// to, so the next pass takes what an edit did not reach instead of reading it.
struct Row {
    before: Checkpoint,
    /// The state is the one the text gives, rather than one an edit above moved
    /// down, which holds only once a walk arrives there in the same state.
    trusted: bool,
    /// `None` when only the state before the line is known: the line was
    /// edited, or a branch open past its end could still take it back.
    line: Option<Shown>,
}

/// What one line came to. The spans index [`DocCache::shown_table`].
struct Shown {
    spans: Box<[Span]>,
    prose: Box<[Prose]>,
    colors: Box<[Colored]>,
}

/// What the worker remembers about one document between requests.
struct DocCache {
    /// The syntax these checkpoints were produced by. A document whose
    /// language changed keeps none of them.
    syntax: String,
    /// What they read as embedded code: a checkpoint laid with other answers
    /// is wrong inside a comment or a string.
    embeds: Embeds,
    /// What that syntax calls a comment and how it indents, worked out once
    /// when it was resolved. An `Arc` so that sending it with every window of
    /// colours is a refcount rather than six strings.
    rules: std::sync::Arc<crate::syntax::SyntaxRules>,
    /// What opens and closes its blocks, whatever language they are in.
    marker: Marker,
    /// What comments are written with inside each stack a line has started in.
    comments: rustc_hash::FxHashMap<Box<[Scope]>, std::sync::Arc<Comments>>,
    /// Ascending by line, and the first is always line zero. Laid a
    /// [`STRIDE`] or more apart, at the first line past that where no branch
    /// is open, since a `fail` can re-read any line after an open one.
    checkpoints: Vec<Checkpoint>,
    /// Checkpoints from before an edit, moved to where their lines are now and
    /// not yet known to hold: all of them past the last of `checkpoints`. See
    /// [`Dirty`] and [`DocCache::converge`].
    candidates: Vec<Candidate>,
    /// Which definitions in the set this document is read through: its own,
    /// and every language embedded in it that a pass has had to unpack.
    ///
    /// A definition costs a megabyte or two once something has parsed with it
    /// (`Syntaxes::materialized` says what and why), and nothing in the set
    /// ever gave one back — so a session that had opened forty kinds of file
    /// carried forty languages of it, whatever was still open. This is what
    /// says it is still worth carrying: when a document goes, everything no
    /// remaining one is filed against is handed back.
    ///
    /// Bounded by the languages in one file, which is one for nearly every
    /// file and a handful for a page of HTML.
    uses: Vec<usize>,
    /// Moves whenever checkpoints are thrown away, so a [`Walk`] that went on
    /// past them can tell that what it would lay next no longer follows on.
    generation: u64,
    /// The window the last pass coloured, ascending by line, moved along with
    /// every edit since. Bounded by the window, not the document.
    shown: Vec<Row>,
    /// The scope stacks `shown`'s spans index.
    shown_table: Vec<Box<[Scope]>>,
    /// The prose, skip and colour selectors `shown` was coloured with.
    shown_with: [String; 3],
    /// The line the last pass stopped inside, at the edge of what the editor
    /// draws: a wider window goes on from there rather than from its start.
    mid: Option<MidLine>,
    /// The lines last pinned above the window: [`HighlightMap::above`].
    heads: Vec<Head>,
}

/// A line above the window, coloured to be pinned over it.
struct Head {
    line: usize,
    /// The first line that was not read for it: a change from there on is none of its.
    until: usize,
    spans: Box<[Span]>,
    stacks: Vec<Box<[Scope]>>,
}

/// A line read part-way: the state before it, and the parser paused inside it.
struct MidLine {
    before: Checkpoint,
    paused: ParseState,
}

impl DocCache {
    /// The cache of `doc`, for `syntax`: a document read through another
    /// syntax than last time keeps nothing it had.
    fn of<'d>(
        docs: &'d mut HashMap<DocId, DocCache>,
        doc: DocId,
        syntaxes: &Syntaxes,
        syntax: &syntect::parsing::SyntaxReference,
        embeds: &Embeds,
    ) -> &'d mut DocCache {
        let cache = docs.entry(doc).or_insert_with(|| DocCache {
            syntax: syntax.name.clone(),
            embeds: embeds.clone(),
            rules: std::sync::Arc::new(syntaxes.rules_for(syntax)),
            marker: Marker::new(syntaxes.folds()),
            comments: Default::default(),
            checkpoints: vec![Checkpoint::top(syntax)],
            candidates: Vec::new(),
            uses: Vec::new(),
            generation: 0,
            shown: Vec::new(),
            shown_table: Vec::new(),
            shown_with: Default::default(),
            mid: None,
            heads: Vec::new(),
        });
        if cache.embeds != *embeds {
            cache.embeds = embeds.clone();
            cache.checkpoints = vec![Checkpoint::top(syntax)];
            cache.candidates.clear();
            cache.shown.clear();
            cache.mid = None;
            cache.heads.clear();
            cache.generation += 1;
        }
        if cache.syntax != syntax.name {
            cache.syntax = syntax.name.clone();
            cache.rules = std::sync::Arc::new(syntaxes.rules_for(syntax));
            cache.checkpoints = vec![Checkpoint::top(syntax)];
            cache.candidates.clear();
            cache.shown.clear();
            cache.mid = None;
            cache.heads.clear();
            cache.generation += 1;
            // And what it was read through before is not what it is read
            // through now. Kept, this document would go on holding Perl
            // unpacked because it was Perl until the status bar said otherwise
            // — the pass about to run files what it actually needs.
            cache.uses.clear();
        }
        cache
    }

    /// Forget every checkpoint past `line`, which is the first line whose
    /// state may have changed; the top of the file is always kept.
    fn keep_through(&mut self, line: usize) {
        let kept = self.checkpoints.partition_point(|at| at.line <= line).max(1);
        if kept < self.checkpoints.len() {
            self.generation += 1;
        }
        self.checkpoints.truncate(kept);
    }

    /// The text changed by `dirty`.
    ///
    /// What the edit cannot reach stays; what is past every change becomes a
    /// candidate at the line it moved to; the rest goes.
    fn edited(&mut self, dirty: &Dirty) {
        if *dirty == Dirty::CLEAN {
            return;
        }
        // Paused on the text it was given, which an edit at or above has changed.
        if self.mid.as_ref().is_some_and(|mid| mid.before.line >= dirty.from) {
            self.mid = None;
        }
        self.heads.retain(|head| head.until <= dirty.from);
        let kept = self.checkpoints.partition_point(|at| at.line <= dirty.from).max(1);
        if kept < self.checkpoints.len() {
            self.generation += 1;
        }
        // The walk never went on from the last checkpoint to the first candidate.
        if let Some(first) = self.candidates.first_mut() {
            first.follows = false;
        }
        let laid = self.checkpoints.drain(kept..).map(|at| Candidate { at, follows: true });
        let mut candidates: Vec<Candidate> = laid
            .chain(self.candidates.drain(..))
            .filter_map(|mut candidate| {
                let at = &mut candidate.at;
                if at.line > dirty.from {
                    at.line = dirty.moved(at.line)?;
                    at.shift += dirty.delta;
                }
                Some(candidate)
            })
            .collect();
        candidates.dedup_by_key(|candidate| candidate.at.line);
        let past = candidates.partition_point(|candidate| candidate.at.line <= dirty.from);
        if let Some(first) = candidates.get_mut(past) {
            first.follows = false;
        }
        self.candidates = candidates;
        // The state before the first edited line still holds; that line does not.
        self.shown.retain_mut(|row| {
            let at = row.before.line;
            if at == dirty.from {
                row.line = None;
            } else if at > dirty.from {
                let Some(now) = dirty.moved(at) else { return false };
                row.before.line = now;
                row.before.shift += dirty.delta;
                row.trusted = false;
            }
            true
        });
    }

    /// Where a walk towards `line` starts: the nearest checkpoint, or a line of
    /// the last window nearer it whose state nothing has moved.
    fn start(&self, line: usize) -> Checkpoint {
        let resume = self.resume(line);
        let row = self.shown[..self.shown.partition_point(|row| row.before.line <= line)]
            .iter()
            .rev()
            .find(|row| row.trusted);
        match row {
            Some(row) if row.before.line > resume.line => row.before.clone(),
            _ => resume.clone(),
        }
    }

    /// The lines from `line` on that the last pass coloured and that will come
    /// out the same: their text is untouched and the walk is in the state they
    /// were read from. Taken out of `shown`, with the state after the last of
    /// them, so the walk goes on from there.
    fn reuse(
        &mut self,
        line: usize,
        state: &ParseState,
        stack: &ScopeStack,
        inner: &Carry,
        last: usize,
    ) -> Option<(Vec<Row>, Checkpoint)> {
        let at = self.shown.partition_point(|row| row.before.line < line);
        let row = self.shown.get(at).filter(|row| row.before.line == line)?;
        if !row.trusted && !row.before.agrees(state, stack, inner) {
            return None;
        }
        let mut end = at;
        while let [this, next, ..] = &self.shown[end..] {
            if this.line.is_none() || next.before.line != this.before.line + 1 || this.before.line >= last {
                break;
            }
            end += 1;
        }
        if end == at {
            return None;
        }
        let after = self.shown[end].before.clone();
        Some((self.shown.drain(at..end).collect(), after))
    }

    /// Whether the walk, about to read `line` from `state` and `stack`, has come
    /// back to where it was before the edit: if so, every candidate down to the
    /// next edit is true again and joins the checkpoints. Candidates the walk
    /// has gone past are dropped, since it has found out they no longer hold.
    fn converge(&mut self, line: usize, state: &ParseState, stack: &ScopeStack, inner: &Carry) -> bool {
        let passed = self.candidates.partition_point(|candidate| candidate.at.line < line);
        self.candidates.drain(..passed);
        let agrees = self
            .candidates
            .first()
            .is_some_and(|Candidate { at, .. }| at.line == line && at.agrees(state, stack, inner));
        let joins = agrees && self.checkpoints.last().is_some_and(|last| last.line < line);
        if joins {
            let more = self.candidates[1..].iter().take_while(|candidate| candidate.follows).count();
            self.checkpoints.extend(self.candidates.drain(..=more).map(|candidate| candidate.at));
        }
        joins
    }

    /// The nearest checkpoint at or before `line`.
    fn resume(&self, line: usize) -> &Checkpoint {
        let at = self.checkpoints.partition_point(|at| at.line <= line);
        &self.checkpoints[at.saturating_sub(1)]
    }

    /// Whether the walk has gone a stride past the last checkpoint and
    /// `state` is one no `fail` can take back.
    fn due(&self, line: usize, state: &ParseState, inner: &Carry) -> bool {
        !state.is_speculative()
            && !inner.is_speculative()
            && self.checkpoints.last().is_some_and(|last| last.line + STRIDE <= line)
    }

    /// Remember the state before `line`, unless a checkpoint there or later
    /// already does.
    fn lay(&mut self, line: usize, state: &ParseState, stack: &ScopeStack, shift: isize, inner: &Carry) {
        if self.checkpoints.last().is_some_and(|last| last.line < line) {
            self.checkpoints.push(Checkpoint {
                line,
                state: state.clone(),
                stack: stack.clone(),
                shift,
                inner: inner.clone(),
            });
        }
    }

    /// File under this document whatever the pass just run had to unpack.
    ///
    /// `before` is [`Syntaxes::materialized`] as it stood when the pass
    /// started: what is unpacked now and was not then is what colouring *this*
    /// document needed. Its own definition goes in whether or not this pass
    /// was the one that unpacked it — another document may have got there
    /// first, and this one needs it just the same.
    fn used(&mut self, own: usize, before: &[bool], syntaxes: &Syntaxes) {
        let now = syntaxes.materialized();
        let unpacked = (0..now.len()).filter(|&at| now[at] && !before.get(at).is_some_and(|b| *b));
        for index in std::iter::once(own).chain(unpacked) {
            if !self.uses.contains(&index) {
                self.uses.push(index);
            }
        }
    }
}

/// What the state layer is told of a set.
fn listed(syntaxes: &Syntaxes) -> Action {
    Action::SyntaxesListed {
        names: syntaxes.names(),
        identity: syntaxes.identity(),
        warnings: syntaxes.warnings().to_vec(),
    }
}

fn run(rx: Receiver<Message>, actions: Sender<Action>) {
    // Built once, here, and never mutated: the UI thread neither waits for it
    // nor shares it.
    let loading = Work::new("Loading syntax definitions").passing().start(&actions);
    let mut syntaxes = Syntaxes::load();
    drop(loading);
    let mut docs: HashMap<DocId, DocCache> = HashMap::new();
    // Languages no open document uses, most recently closed first; see `forget_unused`.
    let mut recently_closed: Vec<usize> = Vec::new();
    // Warmed only while nothing on screen is waiting for colours, one at a time.
    let mut kept = Kept::default();
    // What the set can colour with, said once as soon as it is known: this is
    // the only thread the set lives on, and the status bar's menu has to be
    // able to offer what is actually there rather than the twenty names the
    // `Language` enum happens to carry.
    let _ = actions.send(listed(&syntaxes));

    // What has been asked for and not yet answered: at most one job per
    // document, since the state layer keeps one in flight per document, and a
    // job that ran out of its slice waits here with its walk. They wait rather
    // than being coloured as they come off the channel, so the choice of what
    // to do next is made over everything that is waiting instead of over
    // whichever arrived first: ten files landing at once must not put the
    // window the user is looking at tenth.
    let mut jobs: Vec<Job> = Vec::new();
    // Blocks being looked for, a slice between one slice of colours and the next.
    let mut folding: Vec<FoldJob> = Vec::new();
    // Lines a save asked about, ahead of everything: somebody waits for the file.
    let mut asked: Vec<StringsJob> = Vec::new();
    // Where each document on screen is. Empty until the state layer has said,
    // and then nothing runs: everything it asks for is on screen, and it says
    // so in the same frame.
    let mut shown: HashMap<DocId, Priority> = HashMap::new();

    loop {
        // Block only when there is nothing to do, and work only once the
        // channel has run dry, so no choice is ever made with a message still
        // unread.
        let runnable = jobs.iter().any(|job| shown.contains_key(&job.req.doc)) || !folding.is_empty() || !asked.is_empty() || !kept.cold.is_empty();
        let msg = match runnable {
            false => match rx.recv() {
                Ok(msg) => Some(msg),
                Err(_) => return,
            },
            true => match rx.try_recv() {
                Ok(msg) => Some(msg),
                Err(crossbeam_channel::TryRecvError::Empty) => None,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return,
            },
        };
        let Some(msg) = msg else {
            if let Some(mut job) = asked.pop() {
                let deadline = std::time::Instant::now() + SLICE;
                match job.step(&syntaxes, &mut docs, &mut || std::time::Instant::now() >= deadline) || job.until <= std::time::Instant::now() {
                    true => {
                        if actions.send(job.answer()).is_err() {
                            return;
                        }
                    }
                    false => asked.insert(0, job),
                }
                continue;
            }
            if let Some(mut job) = folding.pop() {
                let deadline = std::time::Instant::now() + SLICE;
                let is_over = job.step(&syntaxes, &mut docs, &mut || std::time::Instant::now() >= deadline);
                if job.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    job.task.finish(crate::state::progress::Ended::Stopped);
                } else if is_over {
                    let text = &job.req.text;
                    let found = Action::BlocksFound { doc: text.doc, version: text.version, view: job.req.view, blocks: job.found };
                    if actions.send(found).is_err() {
                        return;
                    }
                } else {
                    folding.push(job);
                }
            }
            let Some(Job { req, walk, task }) = next_job(&mut jobs, &shown) else {
                // Nothing on screen waiting: the time to warm what is kept.
                if folding.is_empty() && let Some(index) = kept.cold.pop() {
                    syntaxes.warm(&[index]);
                }
                continue;
            };
            let (doc, version) = (req.doc, req.version);
            let deadline = std::time::Instant::now() + SLICE;
            let mut out_of_time = || std::time::Instant::now() >= deadline;
            match highlight(&syntaxes, &mut docs, req, walk, &mut out_of_time) {
                Pass::More(req, walk) => {
                    let task = coloring(&actions, task, &req, Some(&walk));
                    queue(&mut jobs, Job { req, walk: Some(walk), task: Some(task) });
                }
                Pass::Preview { map, syntax, rules, req, walk } => {
                    let preview = Action::Highlights { doc, version, syntax: Some(syntax), rules: Some(rules), map, done: false };
                    if actions.send(preview).is_err() {
                        return;
                    }
                    let task = coloring(&actions, task, &req, walk.as_deref());
                    queue(&mut jobs, Job { req, walk, task: Some(task) });
                }
                Pass::Done(map, syntax, rules) => {
                    if actions
                        .send(Action::Highlights { doc, version, syntax, rules, map, done: true })
                        .is_err()
                    {
                        return;
                    }
                    if let Some(cache) = docs.get(&doc) {
                        syntaxes.materialize(&cache.uses);
                    }
                }
            }
            continue;
        };
        // A save is answered whatever becomes of the text it asked about.
        let is_over = |job: &StringsJob| match &msg {
            Message::Drop(doc) => job.req.text.doc == *doc,
            Message::Reload => true,
            Message::Request(req) => job.req.text.doc == req.doc && job.req.text.version != req.version,
            Message::Scope(req) => job.req.text.doc == req.doc && job.req.text.version != req.version,
            Message::Fold(req) => job.req.text.doc == req.text.doc && job.req.text.version != req.text.version,
            Message::Strings(req) => job.req.text.doc == req.text.doc,
            Message::Showing(_) | Message::Keep(_) => false,
        };
        for job in asked.extract_if(.., |job| is_over(job)) {
            if actions.send(job.answer()).is_err() {
                return;
            }
        }
        match msg {
            Message::Strings(req) => {
                let text = &req.text;
                arrived(&mut docs, &mut jobs, text.doc, text.version, &text.text, &text.dirty);
                folding.retain(|job| job.req.text.doc != text.doc || job.req.text.version == text.version);
                asked.push(StringsJob::new(*req, &actions));
            }
            Message::Drop(doc) => {
                let closed = docs.remove(&doc).map(|cache| cache.uses).unwrap_or_default();
                // Its checkpoints are gone, so a walk into it would start from
                // the top of a document nobody is showing.
                jobs.retain(|job| job.req.doc != doc);
                folding.retain(|job| job.req.text.doc != doc);
                // And its languages go with it, unless another document is
                // read through them or they are among the `KEPT_CLOSED` most
                // recently closed: a definition unpacked is a megabyte or
                // two that nothing here ever handed back, so the last Perl
                // file closing used to leave Perl's contexts and Oniguruma's
                // compiled patterns behind for the rest of the session. See
                // `DocCache::uses`.
                //
                // Here rather than on a timer, because this is the only moment
                // the answer can change, and it is a moment the user is
                // already waiting on nothing.
                forget_unused(&mut syntaxes, &docs, &closed, &mut recently_closed, KEPT_CLOSED, &kept.indices);
            }
            Message::Reload => {
                let _task = Work::new("Loading syntax definitions").passing().start(&actions);
                syntaxes = Syntaxes::load();
                docs.clear();
                folding.clear();
                recently_closed.clear();
                // A rebuilt set has its own indices, and nothing warm in it.
                kept.resolve(&syntaxes);
                // Every checkpoint was produced by a syntax that may no longer
                // exist, every walk's state included. What was *asked for* is
                // kept: it says which lines of which document are wanted, which
                // is still true, and it will be coloured by the new set from
                // the top.
                //
                // Kept rather than dropped, because a request that never gets
                // a reply is a document that never asks again: the state layer
                // marks it in flight when it sends and clears that on
                // `Action::Highlights`, and the editor widget will not ask for
                // a window it believes is already on its way. A definition
                // dropped into the user folder during a long walk used to
                // leave that file uncoloured until its tab was closed.
                for job in &mut jobs {
                    job.walk = None;
                }
                // A definition dropped into the user folder is a name the menu
                // did not have a moment ago.
                let _ = actions.send(listed(&syntaxes));
            }
            Message::Showing(now) => {
                shown = now;
                // Not worked on until it is shown again.
                for job in jobs.iter_mut().filter(|job| !shown.contains_key(&job.req.doc)) {
                    if let Some(task) = job.task.take() {
                        task.withdraw();
                    }
                }
            }
            Message::Keep(names) => {
                kept.names = names;
                kept.resolve(&syntaxes);
                // One no longer named is a language like any other again.
                forget_unused(&mut syntaxes, &docs, &[], &mut recently_closed, KEPT_CLOSED, &kept.indices);
            }
            Message::Fold(req) => {
                let text = &req.text;
                arrived(&mut docs, &mut jobs, text.doc, text.version, &text.text, &text.dirty);
                // One at a time in a document, and none for text that is gone.
                folding.retain(|job| job.req.text.doc != text.doc);
                folding.push(FoldJob::new(*req, &actions));
            }
            Message::Scope(req) => {
                arrived(&mut docs, &mut jobs, req.doc, req.version, &req.text, &req.dirty);
                folding.retain(|job| job.req.text.doc != req.doc || job.req.text.version == req.version);
                let (doc, version, view, at, ask) =
                    (req.doc, req.version, req.view, req.at, req.ask);
                let mut told = Work::new("Reading the scopes").passing().once_slow(&actions);
                let (scopes, syntax) = scope_at(&syntaxes, &mut docs, *req, &mut |line| told.advance(1, || format!("line {line}")));
                if actions
                    .send(Action::ScopeAt {
                        doc,
                        version,
                        view,
                        at,
                        syntax,
                        scopes,
                        ask,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Message::Request(req) => {
                arrived(&mut docs, &mut jobs, req.doc, req.version, &req.text, &req.dirty);
                folding.retain(|job| job.req.text.doc != req.doc || job.req.text.version == req.version);
                if req.drawn && req.segments.is_empty() {
                    let resolved = resolve(&syntaxes, &req);
                    let rules = DocCache::of(&mut docs, req.doc, &syntaxes, resolved.syntax, &req.embeds).rules.clone();
                    let name = resolved.syntax.name.as_str();
                    // The spans and the swatches would come out as the ones
                    // drawn; a walk is worth its time only for the prose.
                    let walking = !req.prose_scopes.is_empty()
                        && crate::user::language_tool::names_syntax(&req.prose_syntaxes, name);
                    let syntax = std::sync::Arc::from(name);
                    if actions.send(Action::SyntaxNamed { doc: req.doc, syntax, rules, walking }).is_err() {
                        return;
                    }
                    if !walking {
                        // The checkpoints it would have laid are laid by the
                        // first request that needs them.
                        jobs.retain(|job| job.req.doc != req.doc);
                        continue;
                    }
                }
                queue(&mut jobs, Job { req, walk: None, task: None });
            }
        }
    }
}

/// A request waiting for the thread, and how far its pass got if it has had
/// a slice already.
struct Job {
    req: Box<HighlightRequest>,
    walk: Option<Box<Walk>>,
    /// Listed once it has gone past its first slice.
    task: Option<Reporter>,
}

/// The row of a pass that is not over: lines read, of the lines it reads to.
fn coloring(actions: &Sender<Action>, task: Option<Reporter>, req: &HighlightRequest, walk: Option<&Walk>) -> Reporter {
    let mut task = task.unwrap_or_else(|| {
        let name = req.path.as_deref().and_then(Path::file_name).map(|name| name.to_string_lossy());
        Work::new(format!("Coloring {}", name.as_deref().unwrap_or("text"))).passing().once_slow(actions)
    });
    let (done, total) = walk.map_or((0, 0), |walk| (walk.line as u64, walk.last as u64));
    task.reach(done, total, String::new);
    task
}

/// How many languages no open document uses stay unpacked, so closing a file
/// and opening another of its kind does not pay the unpack again. A megabyte
/// or two each.
const KEPT_CLOSED: usize = 5;

/// Hand back every definition no open document is read through, bar the
/// `kept_closed` most recently closed.
///
/// The keep list is the union of what each remaining document has needed
/// ([`DocCache::uses`]) — its own language and whatever is embedded in it — so
/// a language is given up only when the last file in it has gone. `closed` is
/// what the document that just went had needed, and goes to the front of
/// `recently_closed`. Nothing is lost either way: a definition given back is
/// unpacked again from the bytes the set still holds, and the document that
/// needs it files it under itself on that pass, so a wrong guess here costs
/// one unpack and cannot repeat.
///
/// Answers how many were given back, which is what the test asserts on.
fn forget_unused(
    syntaxes: &mut Syntaxes,
    docs: &HashMap<DocId, DocCache>,
    closed: &[usize],
    recently_closed: &mut Vec<usize>,
    kept_closed: usize,
    pinned: &[usize],
) -> usize {
    let in_use: Vec<usize> = docs
        .values()
        .flat_map(|cache| cache.uses.iter().copied())
        .collect();
    recently_closed.retain(|index| !closed.contains(index));
    recently_closed.splice(0..0, closed.iter().copied());
    recently_closed.retain(|index| !in_use.contains(index));
    recently_closed.truncate(kept_closed);
    let keep: Vec<usize> = in_use
        .into_iter()
        .chain(recently_closed.iter().copied())
        .chain(pinned.iter().copied())
        .collect();
    syntaxes.forget_all_but(&keep)
}

/// A request for `doc` at `version` has arrived, carrying the edits since the
/// last one.
///
/// Applied here, in the order requests were sent, rather than when the work is
/// done: a scope request answered at once and a colouring job still waiting
/// must not apply theirs out of turn. And a job still waiting on older text is
/// moved onto this text, so nothing ever walks a version the checkpoints have
/// left behind; its reply is newer, which is only better.
fn arrived(
    docs: &mut HashMap<DocId, DocCache>,
    jobs: &mut [Job],
    doc: DocId,
    version: u64,
    text: &Rope,
    dirty: &Dirty,
) {
    if let Some(cache) = docs.get_mut(&doc) {
        cache.edited(dirty);
    }
    for job in jobs.iter_mut().filter(|job| job.req.doc == doc && job.req.version < version) {
        job.req.text = text.clone();
        job.req.version = version;
        job.walk = None;
    }
}

/// Put a job in the queue: one entry per document, always.
///
/// The state layer keeps one job in flight per document and so cannot send a
/// second, and replacing rather than appending means that stays true here
/// whatever it does. A walk handed back goes to the end, behind the work that
/// arrived while it ran.
fn queue(jobs: &mut Vec<Job>, job: Job) {
    jobs.retain(|queued| queued.req.doc != job.req.doc);
    jobs.push(job);
}

/// The job to give the thread next, or none while nothing waiting is on
/// screen: the window the user is in before any other window, and among those
/// the one that has waited longest. A walk under colours already drawn
/// (`HighlightRequest::drawn`) goes after every one that is not.
///
/// A document nobody is showing waits, walk and all, and goes on from where
/// it stopped when it is shown again: colours are for a view to draw, and a
/// tab put away mid-walk is not worth the thread the one brought forward
/// needs. Passing one over cannot starve it either, because a slice is
/// bounded and a document is only ever asked about once at a time.
fn next_job(jobs: &mut Vec<Job>, shown: &HashMap<DocId, Priority>) -> Option<Job> {
    let rank = |job: &Job| {
        let shown = match shown.get(&job.req.doc)? {
            Priority::Front => 0,
            Priority::Behind => 1,
        };
        Some(shown + 2 * usize::from(job.req.drawn))
    };
    let at = (0..jobs.len())
        .filter(|&at| rank(&jobs[at]).is_some())
        .min_by_key(|&at| rank(&jobs[at]))?;
    Some(jobs.remove(at))
}

/// What one pass of the colourer produced: the window, or the news that it is
/// still on its way to it.
enum Pass {
    Done(
        HighlightMap,
        Option<std::sync::Arc<str>>,
        Option<std::sync::Arc<SyntaxRules>>,
    ),
    /// The same request and how far it got, to be given back to `highlight`
    /// when the thread is free. Nothing is sent to the editor for it: the job
    /// is still in flight as far as the state layer is concerned, and the
    /// colours on screen are the ones it already had rather than a flash of
    /// none.
    More(Box<HighlightRequest>, Box<Walk>),
    /// [`Pass::More`], with what the window has come to so far: the walk is
    /// inside a long line with lines asked for below it, and has read as much
    /// of it as the editor draws. The rest of it takes as long as it takes. Or
    /// the window is whole, with no walk left, and lines above it are not.
    Preview {
        map: HighlightMap,
        syntax: std::sync::Arc<str>,
        rules: std::sync::Arc<SyntaxRules>,
        req: Box<HighlightRequest>,
        walk: Option<Box<Walk>>,
    },
}

/// A pass that ran out of [`SLICE`]: everything it had, so the next slice
/// starts on the line it stopped before, with the parse state, the lines a
/// `fail` can still take back and the window coloured so far.
struct Walk {
    /// The next line to read.
    line: usize,
    /// Set while `line` is part-read: the parser paused inside it.
    mid_line: bool,
    /// The state before `line`, while it can become a row of the window: kept
    /// across the slices a long line takes.
    line_start: Option<Checkpoint>,
    first: usize,
    last: usize,
    /// The end of the lines asked for, short of the margin: a line at or past
    /// its last has nothing asked for below it, and can be cut at `reach`.
    asked: usize,
    /// [`HighlightRequest::reach`], with [`REACH_MARGIN`].
    reach: usize,
    /// Whether the window so far has been sent while a long line is read.
    previewed: bool,
    /// Where the last line was cut, in characters: [`HighlightMap::cut`].
    cut: Option<usize>,
    state: ParseState,
    stack: ScopeStack,
    /// The shift of the state the walk went on from. See [`Checkpoint::shift`].
    shift: isize,
    /// The window as this pass leaves it, to become [`DocCache::shown`].
    rows: Vec<Row>,
    /// Each stack of [`DocCache::shown_table`] as interned in `scopes`, once
    /// a line reused needs it.
    remap: Vec<Option<u32>>,
    lines: Vec<Box<[Span]>>,
    prose: Vec<Prose>,
    colors: Vec<Colored>,
    scopes: Scopes,
    /// The lines a `fail` can still take back — see `Buffered`. Empty
    /// whenever no branch point is open, which is nearly always.
    buffered: Vec<Buffered>,
    proser: Proser,
    colorer: Colorer,
    /// The doc comment the walk is inside, and the lines of it Markdown may
    /// still revise — the same bookkeeping as `buffered`, for the second parser.
    inner: Carry,
    inner_held: Vec<InnerHeld>,
    /// The stacks Markdown gave the doc text, interned apart from the host's:
    /// they become whole stacks only once laid over them (`lay_doc_text`).
    inner_scopes: Scopes,
    /// Each window line's doc text, in line order, laid over the host's spans
    /// when the pass is done and neither parser can revise it any more.
    injected: Vec<Injected>,
    /// [`Syntaxes::materialized`] when the pass began. See `DocCache::used`.
    unpacked_before: Vec<bool>,
    /// The cache's generation it went on from. See `DocCache::generation`.
    generation: u64,
}

/// The syntax a document is read through.
fn resolve<'s>(syntaxes: &'s Syntaxes, req: &HighlightRequest) -> Resolved<'s> {
    syntaxes.resolve(req.syntax_choice.as_deref(), req.language, req.path.as_deref(), &first_line(&req.text))
}

/// One pass of the colourer: the window `req` asks for with the lines pinned
/// over it, or as much of the way there as fits before `out_of_time` says so.
fn highlight(
    syntaxes: &Syntaxes,
    docs: &mut HashMap<DocId, DocCache>,
    req: Box<HighlightRequest>,
    walk: Option<Box<Walk>>,
    out_of_time: &mut dyn FnMut() -> bool,
) -> Pass {
    let line_count = req.text.len_lines();
    let lines = (
        req.window.0.saturating_sub(MARGIN).min(line_count),
        req.window.1.saturating_add(MARGIN).min(line_count),
    );
    let again = req.clone();
    match window(syntaxes, docs, req, walk, lines, out_of_time) {
        Pass::Preview { mut map, syntax, rules, req, walk } => {
            mark(syntaxes, docs, &again, &mut map);
            Pass::Preview { map, syntax, rules, req, walk }
        }
        Pass::Done(mut map, Some(syntax), Some(rules)) => {
            mark(syntaxes, docs, &again, &mut map);
            match pin(syntaxes, docs, &again, &mut map, out_of_time) {
                true => Pass::Done(map, Some(syntax), Some(rules)),
                // The window is kept line by line: the next pass takes it as it is.
                false => Pass::Preview { map, syntax, rules, req: again, walk: None },
            }
        }
        pass => pass,
    }
}

/// Say what is said of the lines of a window as a whole.
fn mark(syntaxes: &Syntaxes, docs: &mut HashMap<DocId, DocCache>, req: &HighlightRequest, map: &mut HighlightMap) {
    let Some(cache) = docs.get_mut(&req.doc) else { return };
    let starts = blocks::starts(&req.text, map.first, map.lines.len());
    mark_heads(cache, &req.text, &starts, map);
    mark_comments(syntaxes, cache, &starts, map);
}

/// Say which lines of the window open a block, and take the line breaks that
/// were kept for it (`runs_of`) out of what is drawn.
fn mark_heads(cache: &mut DocCache, text: &Rope, starts: &[Option<u32>], map: &mut HighlightMap) {
    map.heads = blocks::heads(&mut cache.marker, map.first, &map.lines, &map.stacks, text, starts);
    for line in &mut map.lines {
        if let [visible @ .., last] = &line[..] && last.start == last.end {
            *line = visible.into();
        }
    }
}

/// The most stacks [`DocCache::comments`] remembers, a bound for a long session.
const COMMENTS_KEPT: usize = 4096;

/// Say which lines of the window start in a language whose comments are not the
/// file's: the script of a page, the code in a Markdown fence. By the first
/// character that is no blank, as Sublime Text asks.
fn mark_comments(syntaxes: &Syntaxes, cache: &mut DocCache, starts: &[Option<u32>], map: &mut HighlightMap) {
    let mut by_stack: Vec<Option<std::sync::Arc<Comments>>> = vec![None; map.stacks.len()];
    for ((line, spans), start) in (map.first..).zip(&map.lines).zip(starts) {
        let Some(start) = *start else { continue };
        let Some(span) = spans.get(spans.partition_point(|span| span.end <= start)) else { continue };
        let comments = by_stack[span.scope as usize].get_or_insert_with(|| {
            let stack = &map.stacks[span.scope as usize];
            if let Some(known) = cache.comments.get(stack) {
                return known.clone();
            }
            if cache.comments.len() >= COMMENTS_KEPT {
                cache.comments.clear();
            }
            let found = std::sync::Arc::new(syntaxes.comments_at(stack));
            cache.comments.insert(stack.clone(), found.clone());
            found
        });
        if **comments != cache.rules.comments {
            map.comments.push((line, comments.clone()));
        }
    }
}

/// How much text is read to colour one line pinned above the window. A line
/// under a minified one keeps its plain text rather than hold the thread.
const HEAD_BYTES: usize = 32 * 1024;

/// Put the lines that can be pinned over `map` in it, kept from pass to pass.
/// `false` when time ran out first, after one at least.
fn pin(
    syntaxes: &Syntaxes,
    docs: &mut HashMap<DocId, DocCache>,
    req: &HighlightRequest,
    map: &mut HighlightMap,
    out_of_time: &mut dyn FnMut() -> bool,
) -> bool {
    // Whatever a view further down pins from above the window heads its first line too.
    let above = crate::state::fold::heads(&req.text, req.tab_width, map.first, usize::MAX);
    let Some(cache) = docs.get_mut(&req.doc) else { return true };
    cache.heads.retain(|head| above.contains(&head.line));
    let missing: Vec<usize> = above.iter().copied().filter(|line| !cache.heads.iter().any(|head| head.line == *line)).collect();
    let mut whole = true;
    for (nth, &line) in missing.iter().enumerate() {
        if nth > 0 && out_of_time() {
            whole = false;
            break;
        }
        let head = head(syntaxes, docs, req, line);
        if let Some(cache) = docs.get_mut(&req.doc) {
            cache.heads.push(head);
        }
    }
    let Some(cache) = docs.get_mut(&req.doc) else { return true };
    cache.heads.sort_unstable_by_key(|head| head.line);
    for head in &cache.heads {
        let mut spans = head.spans.clone();
        for span in spans.iter_mut() {
            let stack = &head.stacks[span.scope as usize];
            let at = map.stacks.iter().position(|known| known == stack).unwrap_or_else(|| {
                map.stacks.push(stack.clone());
                map.stacks.len() - 1
            });
            span.scope = at as u32;
        }
        map.above.push((head.line, spans));
    }
    whole
}

/// `req` for other lines of its text, and for their scopes alone.
fn bare(req: &HighlightRequest, window: (usize, usize)) -> Box<HighlightRequest> {
    Box::new(HighlightRequest {
        dirty: Dirty::CLEAN,
        window,
        prose_scopes: String::new(),
        skip_scopes: String::new(),
        color_scopes: String::new(),
        ..req.clone()
    })
}

/// [`window`], leaving what the document's own window left for its next pass.
fn aside(
    syntaxes: &Syntaxes,
    docs: &mut HashMap<DocId, DocCache>,
    req: Box<HighlightRequest>,
    walk: Option<Box<Walk>>,
    lines: (usize, usize),
    out_of_time: &mut dyn FnMut() -> bool,
) -> Pass {
    let doc = req.doc;
    let shown = docs.get_mut(&doc).map(|cache| {
        (
            std::mem::take(&mut cache.shown),
            std::mem::take(&mut cache.shown_table),
            std::mem::take(&mut cache.shown_with),
            cache.mid.take(),
        )
    });
    let pass = window(syntaxes, docs, req, walk, lines, out_of_time);
    if let Some(cache) = docs.get_mut(&doc) {
        (cache.shown, cache.shown_table, cache.shown_with, cache.mid) = shown.unwrap_or_default();
    }
    pass
}

/// Which block each of these lines is in, by the scopes around it: a colour
/// request for the text and how it is read, whose window is not looked at.
pub struct FoldRequest {
    pub view: crate::state::tab::TabId,
    /// And whether what is asked for is only what the block starting there is in.
    pub lines: Vec<(usize, bool)>,
    pub text: Box<HighlightRequest>,
}

/// How far above a line its block is looked for.
const ABOVE: usize = 4096;

/// A [`FoldRequest`] on its way, a run of lines at a time.
struct FoldJob {
    req: FoldRequest,
    found: Vec<(usize, usize)>,
    seek: Option<Seek>,
    /// The run being read, when time ran out inside it.
    run: Option<(Box<HighlightRequest>, Option<Box<Walk>>)>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    task: Reporter,
}

/// Where the search for one line's block has got to.
enum Seek {
    /// Up from the line, for what opens the block; with what was read since `top`.
    Up { line: usize, is_around: bool, top: usize, read: Vec<(usize, Marks)> },
    /// Down from what opens it, for what closes it; read to `next`.
    Down { head: Open, next: usize, blocks: Blocks },
}

impl FoldJob {
    fn new(req: FoldRequest, actions: &Sender<Action>) -> FoldJob {
        let cancel = std::sync::Arc::default();
        let task = Work::new("Finding the block to fold").stopped_at(&cancel).start(actions);
        FoldJob { req, found: Vec::new(), seek: None, run: None, cancel, task }
    }

    /// Read on until `out_of_time` says so. `true` once every line has its answer.
    fn step(&mut self, syntaxes: &Syntaxes, docs: &mut HashMap<DocId, DocCache>, out_of_time: &mut dyn FnMut() -> bool) -> bool {
        let text = self.req.text.text.clone();
        loop {
            let seek = match self.seek.take() {
                Some(seek) => seek,
                None => match self.req.lines.pop() {
                    Some((line, is_around)) => {
                        let line = line.min(text.len_lines() - 1);
                        Seek::Up { line, is_around, top: line + 1, read: Vec::new() }
                    }
                    None => return true,
                },
            };
            let lines = match &seek {
                Seek::Up { top, .. } => (top.saturating_sub(STRIDE), *top),
                Seek::Down { next, .. } => (*next, (next + STRIDE).min(text.len_lines())),
            };
            let (req, walk) = self.run.take().unwrap_or_else(|| (bare(&self.req.text, lines), None));
            match aside(syntaxes, docs, req, walk, lines, out_of_time) {
                Pass::More(req, walk) => self.run = Some((req, Some(walk))),
                Pass::Preview { req, walk, .. } => self.run = Some((req, walk)),
                Pass::Done(map, ..) => {
                    let Some(cache) = docs.get_mut(&self.req.text.doc) else { return true };
                    let read = cache.marker.read(map.first, &map.lines, &map.stacks);
                    self.seek = self.went(seek, lines, read, &text);
                    if out_of_time() {
                        return false;
                    }
                    continue;
                }
            }
            self.seek = Some(seek);
            if out_of_time() {
                return false;
            }
        }
    }

    /// Go on with what a run of lines came to, or be done with this block.
    fn went(&mut self, seek: Seek, (first, last): (usize, usize), mut tokens: Vec<(usize, Marks)>, text: &Rope) -> Option<Seek> {
        match seek {
            Seek::Up { line, is_around, read, .. } => {
                tokens.extend(read);
                let mut blocks = Blocks::default();
                tokens.iter().for_each(|(line, marks)| blocks.read(*line, *marks, |_| {}));
                let block = blocks.iter().filter(|open| !is_around || open.line < line).last();
                match block {
                    Some(head) => Some(Seek::Down { head, next: head.line, blocks: Blocks::default() }),
                    None if first == 0 || line - first > ABOVE => None,
                    None => Some(Seek::Up { line, is_around, top: first, read: tokens }),
                }
            }
            Seek::Down { head, mut blocks, .. } => {
                let mut end = None;
                for (line, marks) in tokens {
                    blocks.read(line, marks, |open| {
                        if open == head {
                            end = Some(line);
                        }
                    });
                    if end.is_some() {
                        break;
                    }
                }
                if end.is_none() && last < text.len_lines() {
                    return Some(Seek::Down { head, next: last, blocks });
                }
                // One nothing closes goes to the end, as in Sublime Text.
                let last = blocks::last_line(text, head.line, end.unwrap_or(last));
                self.found.extend(last.map(|last| (head.line, last)));
                None
            }
        }
    }
}

/// Which of these lines, in order, end in a string: a colour request for the
/// text and how it is read, whose window is not looked at.
pub struct StringsRequest {
    pub lines: Vec<usize>,
    pub text: Box<HighlightRequest>,
}

/// How long a save waits for its [`StringsRequest`]. The lines not read by then
/// are said to end in one, which leaves them as they are.
const SAVE_WAITS: std::time::Duration = std::time::Duration::from_secs(3);

/// A [`StringsRequest`] on its way, a run of lines at a time.
struct StringsJob {
    req: StringsRequest,
    /// How many of its lines are read.
    read: usize,
    found: Vec<usize>,
    /// The run being read, when time ran out inside it.
    run: Option<(Box<HighlightRequest>, Option<Box<Walk>>)>,
    until: std::time::Instant,
    _task: Reporter,
}

impl StringsJob {
    fn new(req: StringsRequest, actions: &Sender<Action>) -> StringsJob {
        let task = Work::new("Reading what is in a string before saving").start(actions);
        StringsJob { req, read: 0, found: Vec::new(), run: None, until: std::time::Instant::now() + SAVE_WAITS, _task: task }
    }

    /// Read on until `out_of_time` says so. `true` once every line has its answer.
    fn step(&mut self, syntaxes: &Syntaxes, docs: &mut HashMap<DocId, DocCache>, out_of_time: &mut dyn FnMut() -> bool) -> bool {
        let text = self.req.text.text.clone();
        while let Some(&first) = self.req.lines.get(self.read) {
            let here = &self.req.lines[self.read..];
            let here = &here[..here.partition_point(|line| *line < first + STRIDE)];
            let lines = (first, here.last().map_or(first, |last| last + 1).min(text.len_lines()));
            let (req, walk) = self.run.take().unwrap_or_else(|| (bare(&self.req.text, lines), None));
            match aside(syntaxes, docs, req, walk, lines, out_of_time) {
                Pass::More(req, walk) => self.run = Some((req, Some(walk))),
                Pass::Preview { req, walk, .. } => self.run = Some((req, walk)),
                Pass::Done(map, ..) => {
                    let ends_in_one = |line: &usize| {
                        let length = crate::state::document::content_len(text.line(*line));
                        // Past where a long line is read, it is not known.
                        !map.covers(*line, line + 1, length) || length > 0 && map.is_in_string(*line, length - 1)
                    };
                    self.found.extend(here.iter().filter(|line| ends_in_one(line)));
                    self.read += here.len();
                }
            }
            if out_of_time() {
                break;
            }
        }
        self.read == self.req.lines.len()
    }

    fn answer(mut self) -> Action {
        self.found.extend(&self.req.lines[self.read..]);
        Action::StringsFound { doc: self.req.text.doc, version: self.req.text.version, lines: self.found }
    }
}

/// Colour one line above the window as a window of its own, with the lines
/// under it that may still settle how it reads.
fn head(syntaxes: &Syntaxes, docs: &mut HashMap<DocId, DocCache>, req: &HighlightRequest, line: usize) -> Head {
    let text = &req.text;
    let until = (line + 1 + MARGIN).min(text.len_lines());
    let plain = Head { line, until, spans: Box::from([]), stacks: Vec::new() };
    let Some(cache) = docs.get_mut(&req.doc) else { return plain };
    if text.line_to_byte(line) - text.line_to_byte(cache.resume(line).line) > HEAD_BYTES {
        return plain;
    }
    let (mut asked, mut walk) = (bare(req, (line, line + 1)), None);
    let map = loop {
        match aside(syntaxes, docs, asked, walk, (line, until), &mut || false) {
            Pass::Done(map, ..) => break map,
            Pass::More(req, more) => (asked, walk) = (req, Some(more)),
            Pass::Preview { req, walk: more, .. } => (asked, walk) = (req, more),
        }
    };
    let mut stacks: Vec<Box<[Scope]>> = Vec::new();
    let mut spans: Box<[Span]> = map.line(line).iter().filter(|span| span.start < span.end).copied().collect();
    for span in spans.iter_mut() {
        let stack = &map.stacks[span.scope as usize];
        let at = stacks.iter().position(|known| known == stack).unwrap_or_else(|| {
            stacks.push(stack.clone());
            stacks.len() - 1
        });
        span.scope = at as u32;
    }
    Head { spans, stacks, ..plain }
}

/// The lines from `first` to `last`, or as much of the way there as fits before
/// `out_of_time` says so — asked between lines, after one at least, so every
/// pass gets somewhere.
fn window(
    syntaxes: &Syntaxes,
    docs: &mut HashMap<DocId, DocCache>,
    req: Box<HighlightRequest>,
    walk: Option<Box<Walk>>,
    (first, last): (usize, usize),
    out_of_time: &mut dyn FnMut() -> bool,
) -> Pass {
    let doc = req.doc;
    let text = req.text.clone();

    // A composed document — a hover reply, an install offer, a tab of results —
    // is several syntaxes stacked in one buffer, each run short. Nothing is
    // kept between requests: a run is read from its own first line each time.
    if !req.segments.is_empty() {
        docs.remove(&doc);
        return Pass::Done(
            highlight_segments(syntaxes, &text, &req.segments, req.window, &req.embeds),
            None,
            None,
        );
    }

    let Resolved { set, syntax } = resolve(syntaxes, &req);
    let name: std::sync::Arc<str> = std::sync::Arc::from(syntax.name.as_str());
    let mut req = req;
    if !crate::user::language_tool::names_syntax(&req.prose_syntaxes, &name) {
        req.prose_scopes.clear();
        req.skip_scopes.clear();
    }
    // Either side of the walk, so that what it had to unpack is filed under
    // this document and given back when the last document needing it goes.
    // See `DocCache::uses`.
    let own = syntaxes.index_of(&Resolved { set, syntax });
    let cache = DocCache::of(docs, doc, syntaxes, syntax, &req.embeds);
    let rules = cache.rules.clone();
    let reader = Reader::new(syntaxes, set, syntax, &req.embeds);

    // Where it left off, unless the checkpoints moved under it in between: then
    // what it would lay next no longer follows on, and the pass starts again
    // from the ones that are left.
    let mut walk = match walk.filter(|walk| walk.generation == cache.generation) {
        Some(walk) => walk,
        None => {
            // The edits that led here were applied to the checkpoints when the
            // request arrived (`arrived`).
            let line_count = text.len_lines();
            let selectors = [&req.prose_scopes, &req.skip_scopes, &req.color_scopes];
            if cache.shown_with.iter().zip(selectors).any(|(was, is)| was != is) {
                cache.shown.clear();
                cache.shown_with = selectors.map(String::clone);
            }
            let resume = cache.start(first);
            Box::new(Walk {
                line: resume.line,
                mid_line: false,
                line_start: None,
                first,
                last,
                asked: req.window.1.min(line_count),
                reach: req.reach.saturating_add(REACH_MARGIN),
                previewed: false,
                cut: None,
                state: resume.state,
                stack: resume.stack,
                shift: resume.shift,
                inner: resume.inner,
                inner_held: Vec::new(),
                inner_scopes: Scopes::default(),
                injected: Vec::new(),
                rows: Vec::new(),
                remap: vec![None; cache.shown_table.len()],
                lines: Vec::with_capacity(last.saturating_sub(first)),
                prose: Vec::new(),
                colors: Vec::new(),
                // Interned for this map alone: a span is an index into the
                // table the map carries, so nothing has to agree with a table
                // from a request before it.
                scopes: Scopes::default(),
                buffered: Vec::new(),
                // Built per request rather than kept: the list is a handful of
                // selectors from a file the user edits. Measured at 9.8 µs for
                // the eighteen `skip_scopes` ships with and 2.8 µs for
                // `color_scopes`, against 1.4 ms for a sixty-line pass.
                proser: Proser::new(&req.prose_scopes, &req.skip_scopes),
                colorer: Colorer::new(&req.color_scopes),
                unpacked_before: syntaxes.materialized(),
                generation: cache.generation,
            })
        }
    };
    let Walk {
        line: next,
        mid_line,
        line_start,
        first,
        last,
        asked,
        reach,
        previewed,
        cut,
        state,
        stack,
        shift,
        rows,
        remap,
        lines,
        prose,
        colors,
        scopes,
        buffered,
        proser,
        colorer,
        inner,
        inner_held,
        inner_scopes,
        injected,
        ..
    } = &mut *walk;
    let (first, last, asked, reach) = (*first, *last, *asked, *reach);
    let mut owned = String::new();

    while *next < last {
        let line = *next;
        // Asked once, when the line is begun rather than resumed.
        let begun = !std::mem::take(mid_line);
        if begun {
            // Plain text above the window has nothing to say about it, however long it is.
            if line < first && buffered.is_empty() && inner_held.is_empty() && inner.same(&Carry::default()) && state.is_inert(set) {
                *next = first;
                *shift += first as isize - line as isize;
                continue;
            }
            // Back where the text was before the edit: everything below is
            // as it was, so a window further down starts from the
            // checkpoint nearest it instead of reading its way there.
            if cache.converge(line, state, stack, inner) && line < first && buffered.is_empty() && inner_held.is_empty() {
                let resume = cache.resume(first);
                if resume.line > line {
                    (*next, *state, *stack, *shift, *inner) =
                        (resume.line, resume.state.clone(), resume.stack.clone(), resume.shift, resume.inner.clone());
                    continue;
                }
            }
            // Laid down on the way past, so the next request resumes here.
            if cache.due(line, state, inner) {
                cache.lay(line, state, stack, *shift, inner);
            }
            // Lines the last pass coloured and nothing has changed since, from
            // a state no `fail` can take back: what they came to is what they
            // would come to again.
            if !state.is_speculative()
                && inner_held.is_empty()
                && let Some((run, after)) = cache.reuse(line, state, stack, inner, last)
            {
                for mut row in run {
                    let at = row.before.line;
                    let Some(shown) = row.line.as_mut().filter(|_| at >= first) else { continue };
                    for span in shown.spans.iter_mut() {
                        let old = span.scope as usize;
                        span.scope = *remap[old].get_or_insert_with(|| scopes.intern(&cache.shown_table[old]));
                    }
                    lines.push(shown.spans.clone());
                    prose.extend(shown.prose.iter().map(|run| Prose { line: at, ..*run }));
                    colors.extend(shown.colors.iter().map(|run| Colored { line: at, ..*run }));
                    row.trusted = true;
                    rows.push(row);
                }
                (*next, *state, *stack, *shift, *inner) = (after.line, after.state, after.stack, after.shift, after.inner);
                continue;
            }
        }
        if begun {
            // The state before a line of the window, while no `fail` can take it back.
            // Markdown's open branch does not stop it: its state carries its own
            // rewind, so a walk resumed here reads this line and every one after
            // it exactly — and the lines it could revise are above it.
            *line_start = (line >= first && !state.is_speculative()).then(|| Checkpoint {
                line,
                state: state.clone(),
                stack: stack.clone(),
                shift: *shift,
                inner: inner.clone(),
            });
            // A line the last pass stopped inside, come to in the state it was
            // read from: it goes on from where it stopped.
            if let Some(mid) = cache.mid.as_ref().filter(|mid| mid.before.line == line && mid.before.agrees(state, stack, inner)) {
                *state = mid.paused.clone();
            }
        }
        let slice = line_str(text.line(line), &mut owned);
        // Prose, colours and interned stacks are for the lines that end up in
        // the map and for no others: everything below the window is walked to
        // rebuild the parse state, not to be looked at, and its runs are
        // dropped the moment they are built. Interning them would put a few
        // hundred scope stacks nothing is drawn under into a table every
        // window's scheme then works out a colour for — a cost proportional to
        // the document, on the one path that must only ever cost what is on
        // screen.
        let keep = line >= first;
        // Where the part of this line the editor draws ends, when the line runs
        // past it and is read from a state nothing above can take back. A line
        // with nothing asked for below it stops there; one with lines below it
        // has to be read whole for them, and sends what is drawn on the way.
        let cuttable = line + 1 >= asked;
        let stop_at = (keep && slice.len() > reach && (cuttable || !*previewed))
            .then(|| line_start.as_ref().filter(|_| buffered.is_empty() && inner_held.is_empty()))
            .flatten()
            .and_then(|_| slice.char_indices().nth(reach).map(|(at, _)| at));
        // A line can be the whole of a slice — a minified one is — so the
        // parser is asked to stop inside it as well, and goes on from there.
        let parsed = state.parse_line_packed(slice, set, &mut |settled| {
            stop_at.is_some_and(|at| settled >= at) || out_of_time()
        });
        let out = match parsed {
            Ok(Some(out)) => {
                say_once(&out.warnings);
                out
            }
            Ok(None) => {
                *mid_line = true;
                // As far as is drawn and no further, so a list of them is short:
                // the rest of a line can settle all at once, with its last bracket.
                let settled = state.paused_line().and_then(|(at, ops)| {
                    let stop = stop_at.filter(|stop| at >= *stop)?;
                    Some((stop, ops.take_while(|(at, _)| *at <= stop).collect::<Vec<_>>()))
                });
                if let Some((at, ops)) = settled {
                    let text = &slice[..at];
                    let mut under = stack.clone();
                    if cuttable {
                        // Done: this is as far as the window goes.
                        let mut extras = Extras {
                            prose: (!proser.is_empty()).then_some(ProseSink { proser: &mut *proser, line, out: &mut *prose }),
                            color: (!colorer.is_empty()).then_some(ColorSink { colorer: &mut *colorer, line, out: &mut *colors }),
                            marker: None,
                        };
                        lines.push(runs_of(Some(&mut *scopes), &mut under, text, ops.into_iter(), &mut extras));
                        *cut = Some(text.chars().count());
                        if let Some(before) = line_start.take() {
                            cache.mid = Some(MidLine { before: before.clone(), paused: state.clone() });
                            rows.push(Row { before, trusted: true, line: None });
                        }
                        break;
                    }
                    *previewed = true;
                    let mut prose = prose.clone();
                    let mut colors = colors.clone();
                    let mut scopes = scopes.clone();
                    let mut extras = Extras {
                        prose: (!proser.is_empty()).then_some(ProseSink { proser: &mut *proser, line, out: &mut prose }),
                        color: (!colorer.is_empty()).then_some(ColorSink { colorer: &mut *colorer, line, out: &mut colors }),
                        marker: None,
                    };
                    let mut lines = lines.clone();
                    lines.push(runs_of(Some(&mut scopes), &mut under, text, ops.into_iter(), &mut extras));
                    let mut stacks = scopes.into_table();
                    if let Some(reader) = &reader {
                        let injected = injected.clone();
                        lay_doc_text(reader, &mut lines, &mut [], &mut stacks, first, injected, &inner_scopes.clone().into_table());
                    }
                    let map = HighlightMap {
                        first,
                        lines,
                        prose,
                        colors,
                        stacks,
                        cut: Some(text.chars().count()),
                        ..Default::default()
                    };
                    walk.generation = cache.generation;
                    cache.used(own, &walk.unpacked_before, syntaxes);
                    return Pass::Preview { map, syntax: name, rules, req, walk: Some(walk) };
                }
                walk.generation = cache.generation;
                cache.used(own, &walk.unpacked_before, syntaxes);
                return Pass::More(req, walk);
            }
            Err(_) => {
                // A syntax that cannot make progress: uncoloured beats wrong,
                // and the next edit rebuilds from a checkpoint. The buffer
                // goes with it — there is nothing left to correct against.
                buffered.clear();
                *inner = Carry::default();
                inner_held.clear();
                if keep {
                    lines.push(Box::from(Vec::new()));
                }
                *next += 1;
                continue;
            }
        };
        *next += 1;
        // A cross-line `fail` first: this line's own ops were parsed from the
        // corrected state, so applying them to an uncorrected stack would
        // colour it from a reading the parser has just discarded.
        if !out.replayed.is_empty() {
            let rebuilt = correct(
                &out.replayed,
                buffered,
                lines,
                prose,
                colors,
                scopes,
                stack,
                proser,
                colorer,
                Some(&mut cache.marker),
                first,
                *shift,
            );
            // A checkpoint past a line that has just been re-read describes a
            // stack the parser no longer agrees with, and the next pass would
            // resume from it. The ones at or before the earliest rebuilt line
            // are still true and the rest go.
            if let Some(at) = rebuilt {
                cache.keep_through(at);
            }
            // The doc text is left as it was read. A comment is a comment under
            // every alternative a branch can take, so the text it gave Markdown,
            // and what Markdown made of it, are the same on the re-read.
        }
        // Asked before `runs_of`, while `stack` is still the one the line
        // starts under.
        let embedded = reader.as_ref().map(|reader| reader.line(inner, stack, slice, out.ops.iter())).unwrap_or_default();
        let mut extras = Extras {
            prose: (keep && !proser.is_empty()).then_some(ProseSink {
                proser: &mut *proser,
                line,
                out: &mut *prose,
            }),
            color: (keep && !colorer.is_empty()).then_some(ColorSink {
                colorer: &mut *colorer,
                line,
                out: &mut *colors,
            }),
            marker: keep.then_some(&mut cache.marker),
        };
        // What this line starts under, kept only while it can still be revised;
        // asked after the parse, since the line a branch opens on is the first
        // one a correction names. Once no branch is open, nothing reaches back.
        let before = state.is_speculative().then(|| stack.clone());
        let spans = runs_of(
            keep.then_some(&mut *scopes),
            stack,
            slice,
            out.ops.iter(),
            &mut extras,
        );
        let mut opened = embedded.opened;
        let mut carried = false;
        for read in embedded.reads {
            if read.role == Role::Closed {
                let spans = runs_of(
                    keep.then_some(&mut *inner_scopes),
                    &mut ScopeStack::new(),
                    &read.fed,
                    read.output.ops.iter().cloned(),
                    &mut Extras::default(),
                );
                if keep {
                    injected.push(Injected { line, carried: false, spans: embed::placed(&spans, &read) });
                }
                continue;
            }
            if read.role == Role::Opened {
                // What the last reading still held can no longer be revised:
                // its parser is about to be replaced.
                settle(inner_held, rows, lines, prose, colors, first);
                inner.open = opened.take();
            }
            let Some(reading) = inner.open.as_mut() else { continue };
            carried = true;
            if !read.output.replayed.is_empty() {
                correct_inner(&read.output.replayed, inner_held, &mut reading.stack, inner_scopes, injected, first);
            }
            let held = reading.is_speculative().then(|| reading.stack.clone());
            let spans = runs_of(
                keep.then_some(&mut *inner_scopes),
                &mut reading.stack,
                &read.fed,
                read.output.ops.iter().cloned(),
                &mut Extras::default(),
            );
            if keep {
                injected.push(Injected { line, carried: true, spans: embed::placed(&spans, &read) });
            }
            match held {
                Some(stack) => inner_held.push(InnerHeld { line, stack, read, host_settled: before.is_none() }),
                None => settle(inner_held, rows, lines, prose, colors, first),
            }
        }
        if !carried {
            settle(inner_held, rows, lines, prose, colors, first);
        }
        let settled = before.is_none() && inner_held.is_empty();
        match before {
            Some(stack) => buffered.push(Buffered {
                line,
                text: slice.to_string(),
                stack,
                ops: out.ops,
            }),
            None => buffered.clear(),
        }
        if let Some(before) = line_start.take() {
            let shown = settled.then(|| Shown {
                spans: spans.clone(),
                prose: prose[prose.partition_point(|run| run.line < line)..].into(),
                colors: colors[colors.partition_point(|run| run.line < line)..].into(),
            });
            rows.push(Row { before, trusted: true, line: shown });
        }
        if keep {
            lines.push(spans);
        }
        if *next < last && out_of_time() {
            // Its own trims are not news to it.
            walk.generation = cache.generation;
            cache.used(own, &walk.unpacked_before, syntaxes);
            return Pass::More(req, walk);
        }
    }
    cache.used(own, &walk.unpacked_before, syntaxes);
    let Walk {
        state,
        stack,
        shift,
        mut rows,
        mut lines,
        prose,
        colors,
        scopes,
        inner,
        inner_scopes,
        injected,
        cut,
        ..
    } = *walk;
    // The state after the window's last line, which is what reusing it needs:
    // none when the walk stopped inside it.
    if cut.is_none() && !state.is_speculative() {
        rows.push(Row {
            before: Checkpoint { line: last, state, stack, shift, inner },
            trusted: true,
            line: None,
        });
    }
    let mut stacks = scopes.into_table();
    if let Some(reader) = &reader {
        lay_doc_text(reader, &mut lines, &mut rows, &mut stacks, first, injected, &inner_scopes.into_table());
    }
    cache.shown = rows;
    cache.shown_table = stacks.clone();
    Pass::Done(
        HighlightMap {
            first,
            lines,
            prose,
            colors,
            stacks,
            cut,
            ..Default::default()
        },
        Some(name),
        Some(rules),
    )
}

/// The scope stack at one character: the same resume-from-a-checkpoint walk the
/// colourer does, stopped at the caret instead of run to the end of a window.
///
/// It shares the colourer's checkpoints, and lays down the ones it passes, so
/// asking costs a stride of lines rather than a file — and asking twice costs
/// nothing the second time. The names come out innermost last, the order
/// `.sublime-syntax` writes them in.
fn scope_at(
    syntaxes: &Syntaxes,
    docs: &mut HashMap<DocId, DocCache>,
    req: ScopeRequest,
    // Told each line read on the way there.
    passed: &mut dyn FnMut(usize),
) -> (Vec<String>, Option<std::sync::Arc<str>>) {
    let ScopeRequest {
        doc,
        language,
        path,
        syntax_choice,
        text,
        at,
        embeds,
        ..
    } = req;

    let at = at.min(text.len_chars());
    let line = text.char_to_line(at);
    let column = at - text.line_to_char(line);

    let Resolved { set, syntax } =
        syntaxes.resolve(syntax_choice.as_deref(), language, path.as_deref(), &first_line(&text));
    let name: std::sync::Arc<str> = std::sync::Arc::from(syntax.name.as_str());
    // The same bookkeeping the colourer does, for the same reason: this walk
    // unpacks definitions too, and a caret in a `<script>` block is how the
    // embedded one gets unpacked without a window of it ever being coloured.
    let own = syntaxes.index_of(&Resolved { set, syntax });
    let unpacked_before = syntaxes.materialized();

    let cache = DocCache::of(docs, doc, syntaxes, syntax, &embeds);
    let reader = Reader::new(syntaxes, set, syntax, &embeds);

    let resume = cache.resume(line);
    let from = resume.line;
    let mut state = resume.state.clone();
    let mut stack = resume.stack.clone();
    let mut inner = resume.inner.clone();
    let shift = resume.shift;
    let mut owned = String::new();
    // The lines a `fail` can still take back, in the host and in what it embeds.
    let mut buffered: Vec<Buffered> = Vec::new();
    let mut inner_held: Vec<InnerHeld> = Vec::new();

    for n in from..line {
        passed(n);
        if cache.due(n, &state, &inner) {
            cache.lay(n, &state, &stack, shift, &inner);
        }
        let slice = line_str(text.line(n), &mut owned);
        if let Ok(out) = parse_whole(&mut state, slice, set) {
            if let Some(at) = correct_stack(&out.replayed, &mut buffered, &mut stack, shift) {
                cache.keep_through(at);
            }
            follow(reader.as_ref(), &mut inner, &mut inner_held, &stack, n, slice, out.ops.iter());
            let before = state.is_speculative().then(|| stack.clone());
            if out.ops.iter().all(|(_, op)| stack.apply(&op).is_ok()) {
                match before {
                    Some(stack) => buffered.push(Buffered { line: n, text: slice.to_string(), stack, ops: out.ops }),
                    None => buffered.clear(),
                }
                continue;
            }
        }
        // A syntax that cannot make progress leaves a stack nobody should
        // report as fact.
        cache.used(own, &unpacked_before, syntaxes);
        return (Vec::new(), Some(name));
    }

    // The caret's own line, walked only as far as the caret. Scope operations
    // come back at ascending byte offsets, so the stack after the last one at
    // or before the caret is the stack the caret is standing in.
    let slice = line_str(text.line(line), &mut owned);
    let byte: usize = slice.chars().take(column).map(|c| c.len_utf8()).sum();
    let mut doc_stack = None;
    // A line of minified code is seconds of reading, and the caret needs it only
    // as far as itself. What such a line embeds is left out, as in a cut line.
    let long = slice.len() > REACH_MARGIN;
    let parsed = match long {
        true => state.parse_line_packed(slice, set, &mut |settled| settled > byte),
        false => parse_whole(&mut state, slice, set).map(Some),
    };
    if let Ok(None) = parsed {
        for (_, op) in state.paused_line().into_iter().flat_map(|(_, ops)| ops).take_while(|(at, _)| *at <= byte) {
            if stack.apply(&op).is_err() {
                break;
            }
        }
    }
    if let Ok(Some(out)) = parsed {
        correct_stack(&out.replayed, &mut buffered, &mut stack, shift);
        // What the embedded language said about the caret's character, when
        // it is in a region: in code, the answer is the stack it is coloured with.
        let reads = follow(reader.as_ref(), &mut inner, &mut inner_held, &stack, line, slice, out.ops.iter());
        if let Some((read, mut before)) = reads.into_iter().find(|(read, _)| (read.column..read.column + read.chars).contains(&column))
            && let Some((fed_byte, _)) = read.fed.char_indices().nth(column - read.column)
        {
            for (offset, op) in &read.output.ops {
                if *offset > fed_byte || before.apply(op).is_err() {
                    break;
                }
            }
            doc_stack = Some(before);
        }
        for (offset, op) in out.ops.iter() {
            if offset > byte {
                break;
            }
            if stack.apply(&op).is_err() {
                break;
            }
        }
    }

    cache.used(own, &unpacked_before, syntaxes);
    let code = reader
        .as_ref()
        .zip(doc_stack)
        .and_then(|(reader, inner)| reader.code_stack(stack.as_slice(), inner.as_slice()));
    (
        code.as_deref().unwrap_or(stack.as_slice()).iter().map(|s| s.build_string()).collect(),
        Some(name),
    )
}

/// Where the prose runs of one line are written, and what decides them.
///
/// Handed in only when the checker is on and only for a line that is in the
/// map, so a file nobody is checking pays nothing for this at all.
struct ProseSink<'a> {
    proser: &'a mut Proser,
    line: usize,
    out: &'a mut Vec<Prose>,
}

/// The same, for the runs that say a colour. Handed in only when a window is
/// showing swatches and only for a line in the map.
struct ColorSink<'a> {
    colorer: &'a mut Colorer,
    line: usize,
    out: &'a mut Vec<Colored>,
}

/// What the two of them come to for one line. One argument rather than two
/// options: they are the same thing — an answer the walk can give while it is
/// already here — and each is `None` whenever nobody is asking for it.
#[derive(Default)]
struct Extras<'a> {
    prose: Option<ProseSink<'a>>,
    color: Option<ColorSink<'a>>,
    /// Asked about the line break, which no span shows.
    marker: Option<&'a mut Marker>,
}

/// A colour run being built up: the columns it covers, and the bytes of the
/// line it is made of. Both, because the columns are what gets painted and the
/// bytes are what gets read.
#[derive(Copy, Clone)]
struct Pending {
    start: usize,
    end: usize,
    start_byte: usize,
    end_byte: usize,
}

/// Close off a candidate run, and keep it if it turns out to say a colour.
///
/// This is the only place the *text* is looked at. Everything up to here was
/// scopes, which say where a value is and nothing about what it is.
fn flush_color(pending: &mut Option<Pending>, line: &str, sink: &mut ColorSink<'_>) {
    let Some(run) = pending.take() else { return };
    let Some(text) = line.get(run.start_byte..run.end_byte) else {
        return;
    };
    let Some(value) = crate::syntax::color::parse(text) else {
        return;
    };
    sink.out.push(Colored {
        line: sink.line,
        start: run.start as u32,
        end: run.end as u32,
        value,
    });
}

/// Take a cross-line `fail`'s corrections and re-colour what they revised.
///
/// The parser hands back a new `ops` for each line it re-read, keyed by the
/// line it is for (counting from one). Everything from the earliest revised
/// line forward is rebuilt: its spans, its prose runs, its colour runs and the
/// scope stack the lines after it are coloured from — the last of those is the
/// one that cannot be skipped, because the line being parsed when the
/// correction arrived was parsed from the corrected stack and not from ours.
///
/// Lines older than the buffer are not ours to fix: the pass resumed from a
/// checkpoint below them, or the branch outlived the buffer. They are left as
/// they were and the rebuild starts at the oldest line that *is* held, which
/// keeps the stack right from there on.
///
/// Answers the earliest line it rebuilt, because a checkpoint laid down over
/// one of them describes a stack that has just been revised.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn correct(
    replayed: &[(usize, Vec<(usize, ScopeStackOp)>)],
    buffered: &mut [Buffered],
    lines: &mut Vec<Box<[Span]>>,
    prose: &mut Vec<Prose>,
    colors: &mut Vec<Colored>,
    scopes: &mut Scopes,
    stack: &mut ScopeStack,
    proser: &mut Proser,
    colorer: &mut Colorer,
    mut marker: Option<&mut Marker>,
    first: usize,
    shift: isize,
) -> Option<usize> {
    // The parser counts from one, and its count is the document's line number
    // less `shift`: a checkpoint carries the state's own count with it, and an
    // edit above moves the document under it.
    let mut earliest = usize::MAX;
    for (at, ops) in replayed {
        let Some(at) = at.checked_sub(1).and_then(|at| at.checked_add_signed(shift)) else { continue };
        let Some(held) = buffered.iter_mut().find(|b| b.line == at) else {
            continue;
        };
        held.ops = ops.clone().into();
        earliest = earliest.min(at);
    }
    let from = buffered.iter().position(|b| b.line >= earliest)?;
    // Everything at or after that line is about to be built again, so what was
    // built for it goes first. Each of the three is in line order already.
    let at = buffered[from].line;
    lines.truncate(at.saturating_sub(first));
    prose.retain(|p| p.line < at);
    colors.retain(|c| c.line < at);
    *stack = buffered[from].stack.clone();
    for held in &mut buffered[from..] {
        let keep = held.line >= first;
        let mut extras = Extras {
            prose: (keep && !proser.is_empty()).then_some(ProseSink {
                proser,
                line: held.line,
                out: prose,
            }),
            color: (keep && !colorer.is_empty()).then_some(ColorSink {
                colorer,
                line: held.line,
                out: colors,
            }),
            marker: marker.as_deref_mut().filter(|_| keep),
        };
        held.stack = stack.clone();
        let spans = runs_of(
            keep.then_some(&mut *scopes),
            stack,
            &held.text,
            held.ops.iter(),
            &mut extras,
        );
        if keep {
            lines.push(spans);
        }
    }
    Some(at)
}

/// [`correct`], for a walk that keeps only the stack.
fn correct_stack(
    replayed: &[(usize, Vec<(usize, ScopeStackOp)>)],
    buffered: &mut [Buffered],
    stack: &mut ScopeStack,
    shift: isize,
) -> Option<usize> {
    if replayed.is_empty() {
        return None;
    }
    correct(
        replayed,
        buffered,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Scopes::default(),
        stack,
        &mut Proser::new("", ""),
        &mut Colorer::new(""),
        None,
        usize::MAX,
        shift,
    )
}

/// A line parsed to its end, in pieces so that a long one's ops are packed on
/// the way. See `ParseState::parse_line_packed`.
fn parse_whole(
    state: &mut ParseState,
    line: &str,
    set: &syntect::parsing::SyntaxSet,
) -> Result<PackedLineOutput, syntect::parsing::ParsingError> {
    /// How many times it is asked whether to pause before it does.
    const PIECE: usize = 1024;
    let mut asked = 0usize;
    loop {
        let out = state.parse_line_packed(line, set, &mut |_| {
            asked += 1;
            asked.is_multiple_of(PIECE)
        })?;
        if let Some(out) = out {
            return Ok(out);
        }
    }
}

/// A line the parser may still take back.
///
/// While a `branch_point` is open (`ParseState::is_speculative`) every line
/// handed back is provisional: a `fail` on a later line rewinds to the branch
/// and re-reads them under another alternative, and says so in
/// `ParseLineOutput::replayed` — a new `ops` for each line it revised. That is
/// not a rare shape. Over upstream's corpus it is 427 lines in Markdown, 288
/// in JavaScript, 96 in C#, 49 in Python, 41 in ShellScript; each one is a
/// line this editor used to leave coloured under the reading the parser had
/// already abandoned.
///
/// So each line is kept, with the stack it *started* under and the ops it was
/// coloured with, for exactly as long as it can still be revised. A correction
/// then costs the lines from the earliest revised one forward — never the
/// document, and never anything the parser is not itself still holding.
struct Buffered {
    line: usize,
    text: String,
    /// The scope stack before this line's first op.
    stack: ScopeStack,
    ops: LineOps,
}

/// A line's reads, each with the stack its parser had before it, taken into
/// `inner` as the colourer takes them: for a walk that only follows the state.
/// `held` are the lines the embedded parser may still take back.
fn follow(
    reader: Option<&Reader<'_>>,
    inner: &mut Carry,
    held: &mut Vec<InnerHeld>,
    stack: &ScopeStack,
    line: usize,
    slice: &str,
    ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone,
) -> Vec<(Read, ScopeStack)> {
    let Some(reader) = reader else { return Vec::new() };
    let embedded = reader.line(inner, stack, slice, ops);
    let mut opened = embedded.opened;
    let mut out = Vec::with_capacity(embedded.reads.len());
    if !embedded.reads.iter().any(|read| read.role == Role::Carried) {
        held.clear();
    }
    for read in embedded.reads {
        let before = match read.role {
            Role::Closed => ScopeStack::new(),
            role => {
                if role == Role::Opened {
                    inner.open = opened.take();
                }
                let Some(reading) = inner.open.as_mut() else { continue };
                if !read.output.replayed.is_empty() {
                    correct_inner(&read.output.replayed, held, &mut reading.stack, &mut Scopes::default(), &mut [], usize::MAX);
                }
                let before = reading.stack.clone();
                match reading.is_speculative() {
                    true => held.push(InnerHeld { line, stack: before.clone(), read: read.clone(), host_settled: false }),
                    false => held.clear(),
                }
                if !read.output.ops.iter().all(|(_, op)| reading.stack.apply(op).is_ok()) {
                    inner.open = None;
                    continue;
                }
                before
            }
        };
        out.push((read, before));
    }
    out
}

/// A line of doc text Markdown may still take back: [`Buffered`], for the
/// parser reading the comment.
struct InnerHeld {
    line: usize,
    /// Markdown's stack before this line's first op.
    stack: ScopeStack,
    read: Read,
    /// Whether the host had nothing left to revise on this line.
    host_settled: bool,
}

/// Markdown can no longer revise the lines it held — its branch resolved, or
/// the comment ended and the parser with it — so what they came to is kept for
/// the next pass, as a line is once neither parser can take it back. Without
/// this every paragraph of a doc comment is read again on every keystroke:
/// Markdown keeps a branch open to the end of a paragraph, in case the next
/// line underlines it into a heading.
fn settle(held: &mut Vec<InnerHeld>, rows: &mut [Row], lines: &[Box<[Span]>], prose: &[Prose], colors: &[Colored], first: usize) {
    for h in held.drain(..).filter(|h| h.host_settled) {
        let Some(spans) = h.line.checked_sub(first).and_then(|at| lines.get(at)) else { continue };
        let Ok(at) = rows.binary_search_by_key(&h.line, |row| row.before.line) else { continue };
        let prose = &prose[prose.partition_point(|p| p.line < h.line)..prose.partition_point(|p| p.line <= h.line)];
        let colors = &colors[colors.partition_point(|c| c.line < h.line)..colors.partition_point(|c| c.line <= h.line)];
        rows[at].line.get_or_insert_with(|| Shown { spans: spans.clone(), prose: prose.into(), colors: colors.into() });
    }
}

/// One region of a line, as spans over the line indexing `Walk::inner_scopes`.
#[derive(Clone)]
struct Injected {
    line: usize,
    /// Read by the parser that goes on from line to line, which a correction
    /// can still revise.
    carried: bool,
    spans: Box<[Span]>,
}

/// Take a cross-line `fail` inside a doc comment and read again what it
/// revised: [`correct`], for the second parser. Only its own spans change —
/// the host's under them are not what was revised.
fn correct_inner(
    replayed: &[(usize, Vec<(usize, ScopeStackOp)>)],
    held: &mut [InnerHeld],
    stack: &mut ScopeStack,
    scopes: &mut Scopes,
    injected: &mut [Injected],
    first: usize,
) {
    let mut earliest: Option<usize> = None;
    for (count, ops) in replayed {
        if let Some(at) = held.iter().position(|h| h.read.count == *count) {
            held[at].read.output.ops = ops.clone();
            earliest = Some(earliest.map_or(at, |e| e.min(at)));
        }
    }
    let Some(from) = earliest else { return };
    *stack = held[from].stack.clone();
    for h in &mut held[from..] {
        h.stack = stack.clone();
        let keep = h.line >= first;
        let spans = runs_of(
            keep.then_some(&mut *scopes),
            stack,
            &h.read.fed,
            h.read.output.ops.iter().cloned(),
            &mut Extras::default(),
        );
        if keep && let Some(region) = injected.iter_mut().rev().find(|i| i.line == h.line && i.carried) {
            region.spans = embed::placed(&spans, &h.read);
        }
    }
}

/// Lay each line's doc examples over the host's spans, and over the copy of
/// them kept for reuse, once the pass is done and neither parser can revise
/// them. A stack the two make together is added to the table once; the rest
/// of the doc text keeps the host's.
fn lay_doc_text(
    reader: &Reader<'_>,
    lines: &mut [Box<[Span]>],
    rows: &mut [Row],
    stacks: &mut Vec<Box<[Scope]>>,
    first: usize,
    injected: Vec<Injected>,
    inner: &[Box<[Scope]>],
) {
    let mut together: HashMap<(u32, u32), u32> = HashMap::new();
    for Injected { line, spans, .. } in injected {
        let Some(host) = line.checked_sub(first).and_then(|at| lines.get_mut(at)) else {
            continue;
        };
        *host = embed::overlay(host, &spans, |under, over| {
            *together.entry((under, over)).or_insert_with(|| {
                match reader.code_stack(&stacks[under as usize], &inner[over as usize]) {
                    Some(stack) => {
                        stacks.push(stack.into_boxed_slice());
                        (stacks.len() - 1) as u32
                    }
                    None => under,
                }
            })
        });
        if let Ok(at) = rows.binary_search_by_key(&line, |row| row.before.line)
            && let Some(shown) = rows[at].line.as_mut()
        {
            shown.spans = host.clone();
        }
    }
}

/// One line's ops: turn the scope stack at each token into a run of colour.
/// Returns the runs in character columns.
///
/// The prose runs and the colour runs come out of the same walk: what a
/// character is inside of is one question, and asking it three times — once
/// for the colour, once for the spell checker, once for the swatches — would
/// be the same state machine run three times over the same line.
///
/// The ops are the caller's, not this function's, because a cross-line `fail`
/// sends back a new `ops` for a line already handed over — and re-colouring
/// that line is this function again, with the stack the line started under.
/// See `Buffered`.
fn runs_of(
    mut scopes: Option<&mut Scopes>,
    stack: &mut ScopeStack,
    line: &str,
    ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone,
    extras: &mut Extras<'_>,
) -> Box<[Span]> {
    let Extras { prose, color, marker } = extras;

    // Byte offsets come back ascending, so one walk of the line converts all
    // of them: a line costs its own length, not its length times its tokens.
    let mut chars = line.char_indices().enumerate();
    let mut column = 0usize;
    let mut byte = 0usize;
    let mut column_at = move |offset: usize| {
        while byte < offset {
            match chars.next() {
                Some((index, (at, c))) => {
                    column = index + 1;
                    byte = at + c.len_utf8();
                }
                None => break,
            }
        }
        column
    };

    // The trailing newline is part of the line the parser is given — Sublime
    // definitions match on it — but it is not a column anybody can see.
    let visible = line.trim_end_matches(['\n', '\r']).len();

    let mut spans: Vec<Span> = Vec::new();
    let mut run_start = 0usize;
    let mut is_prose = prose.as_mut().is_some_and(|p| p.proser.prose(stack.as_slice()));
    let mut is_color = color
        .as_mut()
        .is_some_and(|c| c.colorer.candidate(stack.as_slice()));
    // The run being built. Adjacent candidate runs are one run — which is what
    // turns `rgb`, `(`, `1`, `,` … back into the one string that can be read
    // as a colour — and anything else closes it.
    let mut pending: Option<Pending> = None;
    let push_color = |run: Pending, is_color: bool, pending: &mut Option<Pending>| {
        if !is_color || run.end <= run.start {
            return false;
        }
        match pending {
            Some(last) if last.end == run.start => {
                last.end = run.end;
                last.end_byte = run.end_byte;
            }
            _ => *pending = Some(run),
        }
        true
    };
    // Same merging as the spans: two adjacent runs of prose are one run, so a
    // comment broken into tokens by its own punctuation is one sentence to the
    // checker rather than five fragments.
    let push_prose = |from: usize, to: usize, is_prose: bool, sink: &mut ProseSink<'_>| {
        if !is_prose || to <= from {
            return;
        }
        match sink.out.last_mut() {
            Some(last) if last.line == sink.line && last.end == from as u32 => {
                last.end = to as u32;
            }
            _ => sink.out.push(Prose {
                line: sink.line,
                start: from as u32,
                end: to as u32,
            }),
        }
    };
    // Two brackets side by side are two, though the same scopes are around both.
    let mut is_apart = false;
    let push = |from: usize, to: usize, scope: u32, is_apart: bool, spans: &mut Vec<Span>| {
        if to <= from {
            return;
        }
        // Adjacent runs of one scope are one run — which keeps both the span
        // list and the table of stacks short. It is not what saves the draw
        // calls: two scopes are often one colour, and the paint pass merges
        // again on the colour they come to, which is the thing it draws.
        match spans.last_mut() {
            Some(last) if last.end == from as u32 && last.scope == scope && !is_apart => {
                last.end = to as u32;
            }
            _ => spans.push(Span {
                start: from as u32,
                end: to as u32,
                scope,
            }),
        }
    };

    let mut line_break: Option<Vec<Scope>> = None;
    let has_break = visible < line.len();
    for (offset, op) in ops {
        if offset > visible && has_break && line_break.is_none() && marker.is_some() {
            line_break = Some(stack.as_slice().to_vec());
        }
        let offset = offset.min(visible);
        if offset > run_start {
            let from = column_at(run_start);
            let to = column_at(offset);
            // The stack this run is under is the one in hand: the op that ends
            // it has not been applied yet. Interned *here* rather than after
            // every op, because a token is usually a pop and a push at the
            // same offset, and the stack between the two covers no characters
            // — an entry in the table for it would be a stack nothing points
            // at, and one more colour for every scheme to work out.
            if let Some(scopes) = scopes.as_deref_mut() {
                is_apart = is_apart && marker.as_deref_mut().is_some_and(|marker| marker.marks(stack.as_slice()));
                push(from, to, scopes.intern(stack.as_slice()), is_apart, &mut spans);
                is_apart = false;
            }
            if let Some(sink) = prose.as_mut() {
                push_prose(from, to, is_prose, sink);
            }
            if let Some(sink) = color.as_mut() {
                let run = Pending {
                    start: from,
                    end: to,
                    start_byte: run_start,
                    end_byte: offset,
                };
                if !push_color(run, is_color, &mut pending) {
                    flush_color(&mut pending, line, sink);
                }
            }
            run_start = offset;
        }
        if stack.apply(&op).is_err() {
            break;
        }
        is_apart = true;
        if let Some(sink) = prose.as_mut() {
            is_prose = sink.proser.prose(stack.as_slice());
        }
        if let Some(sink) = color.as_mut() {
            is_color = sink.colorer.candidate(stack.as_slice());
        }
    }
    if visible > run_start {
        let from = column_at(run_start);
        let to = column_at(visible);
        if let Some(scopes) = scopes.as_deref_mut() {
            is_apart = is_apart && marker.as_deref_mut().is_some_and(|marker| marker.marks(stack.as_slice()));
            push(from, to, scopes.intern(stack.as_slice()), is_apart, &mut spans);
        }
        if let Some(sink) = prose.as_mut() {
            push_prose(from, to, is_prose, sink);
        }
        if let Some(sink) = color.as_mut() {
            let run = Pending {
                start: from,
                end: to,
                start_byte: run_start,
                end_byte: visible,
            };
            if !push_color(run, is_color, &mut pending) {
                flush_color(&mut pending, line, sink);
            }
        }
    }
    // Only one that opens or closes a block, as a run of nothing at the end.
    if let (true, Some(marker), Some(scopes)) = (has_break, marker.as_deref_mut(), scopes) {
        let stack = line_break.as_deref().unwrap_or(stack.as_slice());
        if marker.marks(stack) {
            let end = line[..visible].chars().count() as u32;
            spans.push(Span { start: end, end, scope: scopes.intern(stack) });
        }
    }
    // The line ends the last run, whatever it was inside of.
    if let Some(sink) = color.as_mut() {
        flush_color(&mut pending, line, sink);
    }

    spans.into_boxed_slice()
}

/// The parser's warnings — a pattern the engine gave up on, read as no match —
/// on stderr, each once a run: every line the pattern is on says it again.
fn say_once(warnings: &[String]) {
    static SAID: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    if warnings.is_empty() {
        return;
    }
    let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    for warning in warnings {
        if said.insert(warning.clone()) {
            complain!("highlight: {warning}");
        }
    }
}

/// The line as one `&str`, borrowing the rope where it can.
///
/// A rope keeps its text in chunks and a line is usually inside one of them,
/// which is a borrow and nothing else. A line that straddles two has to be
/// copied out, and this is where it is copied *to*: one buffer the caller
/// keeps for the whole walk, emptied and refilled, rather than a fresh
/// `String` for every line that happens to fall on a boundary.
///
/// It ends in `\n` whatever the file ends its lines with, as Sublime Text's do:
/// definitions match on it, and a `\r` in front of it hides a line continuation.
/// A byte order mark is a space as wide to them, which it would hide a line's
/// start behind.
fn line_str<'a>(line: ropey::RopeSlice<'a>, buffer: &'a mut String) -> &'a str {
    match line.as_str() {
        Some(whole) if !whole.ends_with('\r') && !whole.ends_with("\r\n") && !whole.starts_with(BYTE_ORDER_MARK) => whole,
        _ => {
            buffer.clear();
            buffer.extend(line.chunks());
            let text = buffer.strip_suffix('\n').unwrap_or(buffer);
            if let Some(text) = text.strip_suffix('\r') {
                buffer.truncate(text.len());
                buffer.push('\n');
            }
            if buffer.starts_with(BYTE_ORDER_MARK) {
                buffer.replace_range(..BYTE_ORDER_MARK.len_utf8(), "\u{2003}");
            }
            buffer
        }
    }
}

/// Enough of a document's first line to carry a shebang or a modeline, and
/// never a whole line of minified anything.
fn first_line(text: &Rope) -> String {
    let first = text.line(0);
    let end = first.len_chars().min(256);
    let start = usize::from(first.get_char(0) == Some(BYTE_ORDER_MARK));
    line_str(first.slice(start..end), &mut String::new()).to_string()
}

/// A document assembled out of several languages: each run is parsed from a
/// fresh state with its own syntax, and the results are stacked back into one
/// map. Only the runs that reach into `window` are read, each from its own first
/// line, so a tab of results thousands of runs long costs what is on screen.
fn highlight_segments(
    syntaxes: &Syntaxes,
    text: &Rope,
    segments: &[Segment],
    window: (usize, usize),
    embeds: &Embeds,
) -> HighlightMap {
    let mut scopes = Scopes::default();
    let line_count = text.len_lines();
    let first = window.0.min(line_count);
    let last = window.1.min(line_count).max(first);
    let mut lines: Vec<Box<[Span]>> = vec![Box::from(Vec::new()); last - first];
    let slot = |line: usize| (first..last).contains(&line).then(|| line - first);
    for segment in segments {
        if segment.end_line <= first || segment.start_line >= last {
            continue;
        }
        if segment.comment {
            let map = comment_map(syntaxes, text, segment, embeds);
            for line in segment.start_line..segment.end_line.min(line_count) {
                if let Some(at) = slot(line) {
                    // Past the line that opens the comment, and each one's margin.
                    let margin = COMMENT_MARGIN.len() as u32;
                    let spans = map.line(line - segment.start_line + 1).iter().filter(|span| span.end > margin);
                    lines[at] = spans
                        .map(|span| Span {
                            start: span.start.saturating_sub(margin),
                            end: span.end - margin,
                            scope: scopes.intern(&map.stacks[span.scope as usize]),
                        })
                        .collect();
                }
            }
            lay_inline(syntaxes, &mut scopes, text, segment, (first, last), &mut lines);
            continue;
        }
        let Resolved { set, syntax } = segment.name.as_deref().and_then(|name| syntaxes.by_word(name)).unwrap_or_else(
            || syntaxes.resolve(None, segment.language, segment.path.as_deref(), ""),
        );
        let mut state = embed::parser(syntax);
        let mut stack = ScopeStack::new();
        // How many lines the parser has read that are not in the document.
        let ahead = usize::from(segment.prelude.is_some());
        if let Some(prelude) = segment.prelude
            && let Ok(out) = parse_whole(&mut state, prelude, set)
        {
            runs_of(None, &mut stack, prelude, out.ops.iter(), &mut Extras::default());
        }
        let mut owned = String::new();
        // A cross-line `fail` reaches back here too — see `Buffered`. The
        // bookkeeping is smaller than the window pass's because a composed
        // document has no prose runs, no swatches and no checkpoints: a
        // corrected line is one slot of `lines` written again.
        let mut buffered: Vec<Buffered> = Vec::new();
        for line in segment.start_line..segment.end_line.min(last) {
            let slice = match &segment.shadow {
                Some(shadow) if line == segment.start_line => {
                    owned = format!("{shadow}\n");
                    owned.as_str()
                }
                _ => line_str(text.line(line), &mut owned),
            };
            let Ok(out) = parse_whole(&mut state, slice, set) else {
                buffered.clear();
                continue;
            };
            // The parser counts from one, from the segment's first line.
            let mut earliest = None;
            for (at, ops) in out.replayed {
                let Some(at) = (segment.start_line + at).checked_sub(1 + ahead) else {
                    continue;
                };
                if let Ok(held) = buffered.binary_search_by_key(&at, |b| b.line) {
                    buffered[held].ops = ops.into();
                    earliest = Some(earliest.map_or(held, |e: usize| e.min(held)));
                }
            }
            if let Some(from) = earliest {
                stack = buffered[from].stack.clone();
                for held in &mut buffered[from..] {
                    held.stack = stack.clone();
                    let spans = runs_of(
                        Some(&mut scopes),
                        &mut stack,
                        &held.text,
                        held.ops.iter(),
                        &mut Extras::default(),
                    );
                    if let Some(at) = slot(held.line) {
                        lines[at] = spans;
                    }
                }
            }
            // Asked after the parse: see the window pass.
            let before = state.is_speculative().then(|| stack.clone());
            // No swatches in a composed document: it is a hover reply or an
            // offer, and the colours in one are not text anybody can edit.
            let spans = runs_of(
                Some(&mut scopes),
                &mut stack,
                slice,
                out.ops.iter(),
                &mut Extras::default(),
            );
            if let Some(at) = slot(line) {
                lines[at] = spans;
            }
            match before {
                Some(stack) => buffered.push(Buffered {
                    line,
                    text: slice.to_string(),
                    stack,
                    ops: out.ops,
                }),
                None => buffered.clear(),
            }
        }
        lay_inline(syntaxes, &mut scopes, text, segment, (first, last), &mut lines);
    }
    HighlightMap {
        first,
        lines,
        stacks: scopes.into_table(),
        ..Default::default()
    }
}

/// What a line of a comment starts with, which its grammar looks for a tag after.
const COMMENT_MARGIN: &str = " * ";

/// The lines of a documentation comment, coloured by the pass that colours a
/// file, in a file that is only that comment.
fn comment_map(syntaxes: &Syntaxes, text: &Rope, segment: &Segment, embeds: &Embeds) -> HighlightMap {
    let (from, to) = (segment.start_line, segment.end_line.min(text.len_lines()));
    let mut file = String::from("/**\n");
    for line in from..to {
        file.push_str(COMMENT_MARGIN);
        file.push_str(line_str(text.line(line), &mut String::new()).trim_end());
        file.push('\n');
    }
    file.push_str(" */\n");
    let lines = to - from + 1;
    let mut asked = Box::new(HighlightRequest {
        doc: DocId::default(),
        version: 0,
        language: segment.language,
        path: None,
        syntax_choice: None,
        text: Rope::from(file),
        dirty: Dirty::ALL,
        window: (0, lines),
        reach: usize::MAX,
        prose_scopes: String::new(),
        skip_scopes: String::new(),
        prose_syntaxes: Vec::new(),
        drawn: false,
        color_scopes: String::new(),
        segments: Vec::new(),
        embeds: embeds.clone(),
        tab_width: 4,
    });
    let mut walk = None;
    let mut docs = HashMap::new();
    loop {
        (asked, walk) = match window(syntaxes, &mut docs, asked, walk, (0, lines), &mut || false) {
            Pass::Done(map, ..) => return map,
            Pass::More(req, more) => (req, Some(more)),
            Pass::Preview { req, walk: more, .. } => (req, more),
        };
    }
}

/// The runs of a segment that are something of their own, over what was drawn.
fn lay_inline(
    syntaxes: &Syntaxes,
    scopes: &mut Scopes,
    text: &Rope,
    segment: &Segment,
    (first, last): (usize, usize),
    lines: &mut [Box<[Span]>],
) {
    for inline in segment.inline.iter().filter(|inline| (first..last).contains(&inline.line)) {
        let spans = inline_spans(syntaxes, scopes, text, inline);
        let line = &mut lines[inline.line - first];
        *line = overlaid(line, inline, spans);
    }
}

/// What a run named outright is made of: its scopes from end to end, and inside
/// them whatever its language makes of it.
fn inline_spans(syntaxes: &Syntaxes, scopes: &mut Scopes, text: &Rope, inline: &Inline) -> Box<[Span]> {
    let line = text.line(inline.line);
    let len = line.len_chars();
    let (start, end) = ((inline.start as usize).min(len), (inline.end as usize).min(len));
    let words = line.slice(start..end.max(start)).to_string();
    let outer: ScopeStack = inline.scopes.parse().unwrap_or_default();
    let parsed = inline.code.and_then(|language| {
        let Resolved { set, syntax } = syntaxes.resolve(None, language, None, "");
        parse_whole(&mut embed::parser(syntax), &words, set).ok()
    });
    let ops = parsed.iter().flat_map(|out| out.ops.iter());
    let mut own = Scopes::default();
    let mut spans = runs_of(Some(&mut own), &mut outer.clone(), &words, ops, &mut Extras::default());
    // A name on its own is no more than a name to the grammar, and most schemes
    // draw one as they draw prose: it stays what the run is.
    let names = [Scope::new("variable.other"), Scope::new("variable.parameter")].map(|name| name.ok());
    let ids: Vec<u32> = own
        .into_table()
        .iter()
        .map(|stack| {
            let bare = stack.last().is_some_and(|last| names.iter().flatten().any(|name| name.is_prefix_of(*last)));
            scopes.intern(if bare { outer.as_slice() } else { stack })
        })
        .collect();
    for span in &mut spans {
        span.start += inline.start;
        span.end += inline.start;
        span.scope = ids[span.scope as usize];
    }
    spans
}

/// A line's spans with a run of it said again.
fn overlaid(line: &[Span], inline: &Inline, over: Box<[Span]>) -> Box<[Span]> {
    let before = line.iter().filter(|s| s.start < inline.start).map(|s| Span { end: s.end.min(inline.start), ..*s });
    let after = line.iter().filter(|s| s.end > inline.end).map(|s| Span { start: s.start.max(inline.end), ..*s });
    before.chain(over).chain(after).collect()
}

/// What the queue does, which needs no syntax set at all: one entry per
/// document, and the window the user is in served first.
#[cfg(test)]
mod queue_tests {
    use super::*;

    /// Ids come from a slotmap, so a test that wants four distinct ones mints
    /// them the way the editor does.
    fn ids() -> Vec<DocId> {
        let mut docs: slotmap::SlotMap<DocId, ()> = slotmap::SlotMap::with_key();
        (0..4).map(|_| docs.insert(())).collect()
    }

    fn job(doc: DocId, version: u64) -> Job {
        Job {
            req: Box::new(HighlightRequest {
                tab_width: 4,
                doc,
                version,
                language: Language::PlainText,
                path: None,
                syntax_choice: None,
                text: Rope::new(),
                dirty: Dirty::CLEAN,
                window: (0, 0),
                reach: usize::MAX,
                prose_scopes: String::new(),
                skip_scopes: String::new(),
                prose_syntaxes: Vec::new(),
                drawn: false,
                color_scopes: String::new(),
                embeds: crate::user::settings::Settings::default().embeds(),
                segments: Vec::new(),
            }),
            walk: None,
            task: None,
        }
    }

    fn next(jobs: &mut Vec<Job>, shown: &HashMap<DocId, Priority>) -> Option<DocId> {
        next_job(jobs, shown).map(|job| job.req.doc)
    }

    /// A job still waiting when newer text arrives for its document walks the
    /// newer text: the checkpoints have already moved to it, and a walk of the
    /// old text would lay states for lines that are somewhere else now.
    #[test]
    fn a_waiting_job_moves_onto_the_text_that_arrived_after_it() {
        let ids = ids();
        let mut jobs = vec![job(ids[0], 3), job(ids[1], 3)];
        let newer = Rope::from_str("newer\n");
        arrived(&mut HashMap::new(), &mut jobs, ids[0], 5, &newer, &Dirty::ALL);
        assert_eq!(jobs[0].req.version, 5);
        assert_eq!(jobs[0].req.text, newer);
        assert_eq!(jobs[1].req.version, 3, "another document's job is its own");
    }

    /// Ten files landing at once must not put the one being looked at tenth.
    /// The queue is read whole, so the rank decides rather than the order they
    /// arrived in.
    #[test]
    fn the_window_being_worked_in_goes_first() {
        let id = ids();
        let mut jobs: Vec<Job> = id.iter().map(|doc| job(*doc, 1)).collect();
        let shown: HashMap<DocId, Priority> = [
            (id[0], Priority::Behind),
            (id[1], Priority::Behind),
            (id[2], Priority::Front),
            (id[3], Priority::Behind),
        ]
        .into();
        assert_eq!(next(&mut jobs, &shown), Some(id[2]));
        // And then the rest in the order they were asked for: nothing is
        // reordered within a rank, and nothing passed over is dropped.
        assert_eq!(next(&mut jobs, &shown), Some(id[0]));
        assert_eq!(next(&mut jobs, &shown), Some(id[1]));
        assert_eq!(next(&mut jobs, &shown), Some(id[3]));
        assert_eq!(next(&mut jobs, &shown), None);
    }

    /// A walk under colours already drawn is worth less than any that is not,
    /// even one in a window behind: what it adds is prose and swatches.
    #[test]
    fn a_walk_under_colours_already_drawn_goes_last() {
        let id = ids();
        let mut drawn = job(id[0], 1);
        drawn.req.drawn = true;
        let mut jobs = vec![drawn, job(id[1], 1)];
        let shown: HashMap<DocId, Priority> = [(id[0], Priority::Front), (id[1], Priority::Behind)].into();
        assert_eq!(next(&mut jobs, &shown), Some(id[1]));
        assert_eq!(next(&mut jobs, &shown), Some(id[0]));
    }

    /// A tab put away mid-walk waits with its walk, and takes it up again from
    /// where it stopped once it is shown: the thread goes to what is on screen.
    #[test]
    fn a_document_nobody_is_showing_waits() {
        let id = ids();
        let mut jobs = vec![job(id[0], 1), job(id[1], 1)];
        let only_second: HashMap<DocId, Priority> = [(id[1], Priority::Front)].into();
        assert_eq!(next(&mut jobs, &only_second), Some(id[1]));
        assert_eq!(next(&mut jobs, &only_second), None);
        assert_eq!(jobs.len(), 1, "the hidden one was dropped rather than kept");
        let both: HashMap<DocId, Priority> = [(id[0], Priority::Behind), (id[1], Priority::Front)].into();
        assert_eq!(next(&mut jobs, &both), Some(id[0]));
    }

    /// Nothing waiting is nothing to do — the loop blocks rather than
    /// unwrapping an empty queue.
    #[test]
    fn an_empty_queue_has_nothing_to_run() {
        assert!(next_job(&mut Vec::new(), &HashMap::new()).is_none());
    }

    /// A second request for a document replaces the first: it describes a later
    /// version of the same rope, and colouring the one it superseded would be a
    /// pass whose answer is dropped on arrival.
    #[test]
    fn a_document_is_queued_once() {
        let id = ids();
        let mut jobs = vec![job(id[0], 1)];
        queue(&mut jobs, job(id[0], 2));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].req.version, 2);
    }

    /// Two walks at once are two jobs. A single slot for "the walk to resume"
    /// let a second long pass overwrite the first, and the document it belonged
    /// to never heard back — and never asked again, being in flight.
    #[test]
    fn a_second_walk_does_not_replace_the_first() {
        let id = ids();
        let mut jobs = Vec::new();
        queue(&mut jobs, job(id[0], 1));
        queue(&mut jobs, job(id[1], 1));
        assert_eq!(jobs.len(), 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A slice of `SLICE_LINES` lines rather than of the clock, so how many
    /// passes a walk takes is the same on every machine.
    const SLICE_LINES: usize = 4096;

    fn slice() -> impl FnMut() -> bool {
        slice_of(SLICE_LINES)
    }

    fn slice_of(lines: usize) -> impl FnMut() -> bool {
        let mut left = lines;
        move || {
            left = left.saturating_sub(1);
            left == 0
        }
    }

    /// The stack each character of a line is under, as far as the map says.
    fn per_char(map: &HighlightMap, line: usize) -> Vec<String> {
        map.line(line)
            .iter()
            .flat_map(|span| std::iter::repeat_n(stack_of(map, span), (span.end - span.start) as usize))
            .collect()
    }

    /// Every pass of `window` asked to `reach`: the previews on the way, and the map.
    fn reaching(worker: &mut Worker, source: &str, window: (usize, usize), reach: usize) -> (Vec<HighlightMap>, HighlightMap) {
        let mut req = worker.request(source, Language::JavaScript, window);
        req.reach = reach;
        let mut previews = Vec::new();
        let mut walk = None;
        for _ in 0..4096 {
            match highlight(&worker.syntaxes, &mut worker.docs, req, walk, &mut slice_of(64)) {
                Pass::Done(map, ..) => return (previews, map),
                Pass::More(more, part) => (req, walk) = (more, Some(part)),
                Pass::Preview { map, req: more, walk: part, .. } => {
                    previews.push(map);
                    (req, walk) = (more, part);
                }
            }
        }
        panic!("the walk never reached {window:?}")
    }

    /// Plain text says nothing about the lines under it, so a window far down is
    /// read alone, however little time there is and wherever it is asked from.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_window_far_down_plain_text_is_read_alone() {
        let source = "some words\n".repeat(100_000);
        let mut worker = Worker::new();
        for from in [90_000, 200, 99_000] {
            let req = worker.request(&source, Language::PlainText, (from, from + 40));
            let Pass::Done(map, ..) = highlight(&worker.syntaxes, &mut worker.docs, req, None, &mut slice()) else {
                panic!("the text above {from} was read");
            };
            assert_eq!(per_char(&map, from), per_char(&Worker::new().ask("some words\n", Language::PlainText, (0, 1), 0), 0));
        }
        // Those of the windows and their margins; the text has a hundred thousand lines.
        assert!(worker.docs[&worker.doc].checkpoints.len() * STRIDE < 10_000);
    }

    /// A long line with nothing asked for below it is read as far as the
    /// editor draws and a margin past it, and asking for more of it goes on
    /// from there: what comes out is the start of what a whole read gives.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_long_last_line_is_read_as_far_as_it_is_drawn() {
        let source = format!("let x = 1;\n{}\n", "f(a, (b) => `t${c}`); ".repeat(4000));
        let whole = Worker::new().ask(&source, Language::JavaScript, (0, 2), 0);
        let whole = per_char(&whole, 1);

        let mut worker = Worker::new();
        for reach in [80, 20_000, 30_000] {
            let (previews, map) = reaching(&mut worker, &source, (0, 2), reach);
            assert!(previews.is_empty());
            let cut = map.cut.expect("the line runs past what is drawn");
            assert!(cut >= reach + REACH_MARGIN && cut < whole.len(), "{reach}: {cut}");
            let got = per_char(&map, 1);
            assert_eq!(got.len(), cut);
            assert!(got == whole[..cut], "{reach}");
            assert!(map.covers(0, 2, reach) && !map.covers(0, 2, cut + 1));
            assert!(worker.docs[&worker.doc].mid.is_some());
        }
        // An edit on the line takes the paused read with it.
        let mut dirty = Dirty::CLEAN;
        dirty.edited(1, 0, 0);
        arrived(&mut worker.docs, &mut [], worker.doc, 2, &Rope::from_str(&source), &dirty);
        assert!(worker.docs[&worker.doc].mid.is_none());
    }

    /// A long line with lines asked for below it is read whole for them, and
    /// the window is sent once on the way, as far as the line is drawn.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_long_line_above_others_is_shown_on_the_way() {
        let source = format!("{}\nlet y = 2;\nlet z = 3;\n", "f(a, (b) => `t${c}`); ".repeat(4000));
        let whole = Worker::new().ask(&source, Language::JavaScript, (0, 3), 0);
        let (previews, map) = reaching(&mut Worker::new(), &source, (0, 3), 80);
        let [preview] = &previews[..] else { panic!("{} previews", previews.len()) };
        let cut = preview.cut.expect("cut where it is drawn");
        assert_eq!(preview.lines.len(), 1);
        assert!(per_char(preview, 0) == per_char(&whole, 0)[..cut]);
        assert_eq!(map.cut, None);
        for line in 0..3 {
            assert!(per_char(&map, line) == per_char(&whole, line), "line {line}");
        }
    }

    /// A slice that runs out inside the window hands back what it coloured
    /// so far with the rest of the walk, and the map that comes out at the end
    /// is the one a single pass makes. A window of minified lines is where
    /// that matters: one of them can be the whole of a slice.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_window_cut_into_slices_comes_out_whole() {
        let source = "s = \"\"\"\nstill in the string\n\"\"\"\nx = 1  # note\n".repeat(50);
        let whole = Worker::new().ask(&source, Language::Python, (0, 120), 0);

        let mut worker = Worker::new();
        let mut req = worker.request(&source, Language::Python, (0, 120));
        let (mut walk, mut slices) = (None, 0);
        let cut = loop {
            slices += 1;
            match highlight(&worker.syntaxes, &mut worker.docs, req, walk, &mut slice_of(7)) {
                Pass::Done(map, ..) => break map,
                Pass::More(more, part) => (req, walk) = (more, Some(part)),
                    Pass::Preview { req: more, walk: part, .. } => (req, walk) = (more, part),
            }
        };
        assert!(slices > 10, "{slices} slices");
        let read = |map: &HighlightMap| (0..200).map(|line| format!("{:?} {:?}", runs(map, line), map.line(line))).collect::<Vec<_>>();
        assert_eq!(read(&cut), read(&whole));
    }

    /// A worker kept alive across requests, so a test can watch what the
    /// second request does with what the first one left behind.
    pub(super) struct Worker {
        /// Picked by name, over what the language would be.
        syntax: Option<std::sync::Arc<str>>,
        syntaxes: Syntaxes,
        docs: HashMap<DocId, DocCache>,
        doc: DocId,
        /// Which scopes the colourer is to look for colours in. Off unless a
        /// test says otherwise, exactly as it is off for a window that is not
        /// showing swatches.
        color_scopes: String,
        /// The defaults, as for an editor that has not been told otherwise.
        embeds: Embeds,
    }

    impl Worker {
        pub(super) fn new() -> Worker {
            let mut keys = slotmap::SlotMap::<DocId, ()>::with_key();
            let doc = keys.insert(());
            Worker {
                syntax: None,
                syntaxes: Syntaxes::load(),
                docs: HashMap::new(),
                doc,
                color_scopes: String::new(),
                embeds: crate::user::settings::Settings::default().embeds(),
            }
        }

        /// Drops every document's cached passes, keeping the set and its regexes.
        pub(super) fn forget_documents(&mut self) {
            self.docs.clear();
        }

        pub(super) fn ask(
            &mut self,
            source: &str,
            language: Language,
            window: (usize, usize),
            dirty_from: usize,
        ) -> HighlightMap {
            self.ask_prose(source, language, window, dirty_from, "", "")
        }

        fn ask_prose(
            &mut self,
            source: &str,
            language: Language,
            window: (usize, usize),
            dirty_from: usize,
            prose_scopes: &str,
            skip_scopes: &str,
        ) -> HighlightMap {
            self.passes(source, language, window, dirty_from, prose_scopes, skip_scopes)
                .0
        }

        /// What the editor would send for `window` of `source`.
        pub(super) fn request(&self, source: &str, language: Language, window: (usize, usize)) -> Box<HighlightRequest> {
            Box::new(HighlightRequest {
                tab_width: 4,
                doc: self.doc,
                version: 1,
                language,
                path: None,
                syntax_choice: None,
                text: Rope::from_str(source),
                dirty: Dirty::CLEAN,
                window,
                reach: usize::MAX,
                segments: Vec::new(),
                prose_scopes: String::new(),
                skip_scopes: String::new(),
                prose_syntaxes: Vec::new(),
                drawn: false,
                color_scopes: self.color_scopes.clone(),
                embeds: self.embeds.clone(),
            })
        }

        /// The map, and how many passes it took — a long walk hands the thread
        /// back at the end of its slice and is given it again, the way the
        /// worker's loop does between messages.
        fn passes(
            &mut self,
            source: &str,
            language: Language,
            window: (usize, usize),
            dirty_from: usize,
            prose_scopes: &str,
            skip_scopes: &str,
        ) -> (HighlightMap, usize) {
            let mut req = self.request(source, language, window);
            req.syntax_choice = self.syntax.clone();
            let mut dirty = Dirty::CLEAN;
            dirty.everything_from(dirty_from);
            arrived(&mut self.docs, &mut [], self.doc, req.version, &req.text, &dirty);
            req.prose_scopes = prose_scopes.to_string();
            req.skip_scopes = skip_scopes.to_string();
            // Checked in whatever the source turns out to be.
            req.prose_syntaxes = vec![resolve(&self.syntaxes, &req).syntax.name.clone()];
            // Capped, so a walk that never arrives fails the test instead of hanging it.
            let mut walk = None;
            for pass in 1..=64 {
                match highlight(&self.syntaxes, &mut self.docs, req, walk, &mut slice()) {
                    Pass::Done(map, ..) => return (map, pass),
                    Pass::More(more, part) => (req, walk) = (more, Some(part)),
                    Pass::Preview { req: more, walk: part, .. } => (req, walk) = (more, part),
                }
            }
            panic!("the walk never reached {window:?}")
        }

        fn scope(&mut self, source: &str, language: Language, at: usize) -> Vec<String> {
            scope_at(
                &self.syntaxes,
                &mut self.docs,
                ScopeRequest {
                    doc: self.doc,
                    version: 1,
                    view: crate::state::tab::TabId(0),
                    language,
                    path: None,
                    syntax_choice: None,
                    text: Rope::from_str(source),
                    dirty: Dirty::CLEAN,
                    at,
                    ask: crate::state::action::ScopeAsk::Show,
                    embeds: self.embeds.clone(),
                },
                &mut |_| (),
            )
            .0
        }

        fn checkpoints(&self) -> usize {
            self.docs[&self.doc].checkpoints.len()
        }
    }

    fn map_of(source: &str, language: Language, window: (usize, usize)) -> HighlightMap {
        Worker::new().ask(source, language, window, 0)
    }

    fn embeds() -> Embeds {
        crate::user::settings::Settings::default().embeds()
    }

    /// What each run on a line *is*: its whole scope stack, in the vocabulary
    /// a colour scheme writes its rules against. What the colourer decides is
    /// this and nothing else — the colour is the scheme's answer, later.
    fn runs(map: &HighlightMap, line: usize) -> Vec<String> {
        map.line(line)
            .iter()
            .map(|span| stack_of(map, span))
            .collect()
    }

    /// What joining two lines takes off the second, where the first is code with
    /// a comment after it: only the colours say that it is one.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_comment_after_code_goes_on_in_the_line_below() {
        for (source, language, taken) in [
            ("x(); // a\n// b\n", Language::JavaScript, 3),
            ("x(); // a\n  // b\n", Language::JavaScript, 3),
            ("x();\n// b\n", Language::JavaScript, 0),
            ("x(\"// a\");\n// b\n", Language::JavaScript, 0),
            ("x(); /* // a */\n// b\n", Language::JavaScript, 0),
            ("`// a\n// b`\n", Language::JavaScript, 0),
            ("x = 1  # a\n# b\n", Language::Python, 2),
            ("x = '#'\n# b\n", Language::Python, 0),
        ] {
            let mut doc = crate::state::document::Document::new(None, Rope::from_str(source));
            doc.language = language;
            doc.highlights.accept(1, map_of(source, language, (0, 2)));
            assert_eq!(crate::state::comment::mark_to_join(&doc, 0, 1), taken, "{source:?}");
        }
    }

    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_scopes_tell_a_bracket_of_the_code_from_one_in_a_string() {
        let pairs = |source: &str, language: Language, at: usize| {
            let map = map_of(source, language, (0, source.lines().count()));
            let text = ropey::Rope::from_str(source);
            let place = |at: usize| map.place_of(text.char_to_line(at), at - text.line_to_char(text.char_to_line(at)));
            crate::state::brackets::touching(&text, at, "()[]{}", 1000, &place)
        };
        let js = |source: &str, at| pairs(source, Language::JavaScript, at);
        assert_eq!(js("f(\")\")\n", 1), Some((1, 5)));
        assert_eq!(js("f(/[)]/)\n", 1), Some((1, 7)));
        assert_eq!(js("f(/* ) */)\n", 1), Some((1, 9)));
        assert_eq!(js("f(`)${g(1)}`)\n", 1), Some((1, 12)));
        assert_eq!(js("f(`)${g(1)}`)\n", 7), Some((7, 9)));
        assert_eq!(pairs("f(\")\", f\"){g(1)}\")\n", Language::Python, 1), Some((1, 17)));
        assert_eq!(pairs("<a b=\"(\" c=\")\">(d)</a>\n", Language::Html, 15), Some((15, 17)));
        assert_eq!(pairs("text (with [a) link](b)\n", Language::Markdown, 20), Some((20, 22)));
    }

    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_blanks_of_a_string_are_told_from_those_of_the_code() {
        let kept = |source: &str, language: Language| -> Vec<bool> {
            let map = map_of(source, language, (0, source.lines().count()));
            source.lines().enumerate().map(|(at, line)| map.is_in_string(at, line.chars().count() - 1)).collect()
        };
        assert_eq!(kept("a = `b  \nc  \n`;  \n// d  \n", Language::JavaScript), [true, true, false, false]);
        assert_eq!(kept("cat <<E  \na  \nE\nb  \n", Language::Bash)[1..], [true, false, false]);
        assert_eq!(kept("a = '''b  \nc'''  \n", Language::Python), [true, false]);
    }

    /// The last letter before a bracket is of the prose as much as the rest.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_word_against_a_bracket_is_checked_whole() {
        let settings = crate::user::language_tool::LanguageTool::default();
        let source = "see [the words] and [more words](a.md) (some words) *words*\n";
        let map = Worker::new().ask_prose(source, Language::Markdown, (0, 1), 0, &settings.scopes, &settings.skip_scopes);
        let chars: Vec<char> = source.chars().collect();
        let checked = |at: usize| map.prose.iter().any(|run| (run.start as usize..run.end as usize).contains(&at));
        let words = (0..chars.len()).filter(|&at| chars[at..].starts_with(&['w', 'o', 'r', 'd', 's']));
        for at in words {
            assert!((at..at + 5).all(checked), "at {at}: {:?}", map.prose);
        }
    }

    /// Asked of Sublime Text, place by place.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_line_is_commented_as_the_language_it_starts_in() {
        let ways = |source: &str, language: Language| -> Vec<Option<String>> {
            let lines = source.lines().count();
            let map = map_of(source, language, (0, lines));
            let written = |comments: &Comments| match (comments.prefix(), comments.pair()) {
                (Some(prefix), _) => prefix.to_string(),
                (None, Some((open, _))) => open.to_string(),
                (None, None) => String::new(),
            };
            (0..lines).map(|line| map.comments_on(line).map(written)).collect()
        };
        let other = |marker: &str| Some(marker.to_string());
        let page = "<p>text</p>\n<script>\n  let a = 1;\n</script>\n<style>\n  a { b: c }\n</style>\n";
        assert_eq!(ways(page, Language::Html), [None, None, other("//"), None, None, other("/*"), None]);
        let notes = "text\n\n```js\nlet a = 1;\n```\n";
        assert_eq!(ways(notes, Language::Markdown)[3], other("//"));
        assert_eq!(ways(notes, Language::Markdown)[0], None);
    }

    fn stack_of(map: &HighlightMap, span: &Span) -> String {
        map.stacks[span.scope as usize]
            .iter()
            .map(|scope| scope.build_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Is any run on this line inside a scope of this kind?
    fn has(map: &HighlightMap, line: usize, term: &str) -> bool {
        runs(map, line).iter().any(|run| {
            run.split(' ').any(|scope| scope.starts_with(term))
        })
    }

    /// Is *every* run on it?
    fn all_are(map: &HighlightMap, line: usize, term: &str) -> bool {
        let runs = runs(map, line);
        !runs.is_empty()
            && runs.iter().all(|run| {
                run.split(' ').any(|scope| scope.starts_with(term))
            })
    }

    /// The whole point: a TypeScript declaration is comments, strings,
    /// keywords, types and functions — not a page of types alone.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn typescript_gets_every_kind_of_colour() {
        let source = "// a comment\nexport function greet(name: string): number {\n  return 42;\n}\n";
        let map = map_of(source, Language::TypeScript, (0, 4));
        assert!(all_are(&map, 0, "comment"), "{:?}", runs(&map, 0));
        for wanted in ["keyword", "entity.name.function", "support.type"] {
            assert!(
                has(&map, 1, wanted),
                "line 1 has no {wanted}: {:?}",
                runs(&map, 1)
            );
        }
        assert!(has(&map, 2, "constant.numeric"), "no number");
    }

    /// A `<script>` body is JavaScript because the HTML definition says so —
    /// no injection machinery of ours involved.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn html_colours_the_script_it_embeds() {
        let source = "<p>hi</p>\n<script>\nconst x = \"s\";\n</script>\n";
        let map = map_of(source, Language::Html, (0, 4));
        assert!(
            has(&map, 2, "keyword") && has(&map, 2, "string"),
            "embedded script uncoloured: {:?}",
            runs(&map, 2)
        );
    }

    /// The same text read two ways, and the definition allowed to change its
    /// mind: Sublime's `branch`/`fail`, which `vendor/syntect` implements.
    ///
    /// A parenthesised list is the parameters of an arrow function or it is a
    /// group, and nothing at the opening bracket says which — the answer is
    /// past the closing one. So the definition tries the first reading, hits a
    /// `fail` where it does not work out, and the parser rewinds to the
    /// bracket and tries the other. Without that both lines come out the same,
    /// and it is the wrong one.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_definition_may_read_the_same_text_two_ways() {
        if crate::syntax::sublime::without_sublimes_definitions("a_definition_may_read_the_same_text_two_ways") {
            return;
        }
        let map = map_of("const f = (a: number) => a;\n", Language::TypeScript, (0, 1));
        assert!(
            has(&map, 0, "meta.function.parameters"),
            "the parameters were not read as parameters: {:?}",
            runs(&map, 0)
        );
        let map = map_of("const g = (a + b) * c;\n", Language::TypeScript, (0, 1));
        assert!(
            !has(&map, 0, "meta.function"),
            "a parenthesised sum was read as a function: {:?}",
            runs(&map, 0)
        );
    }

    /// A language stops being paid for when its last file closes.
    ///
    /// Unpacking a definition is a megabyte or two, most of it Oniguruma's,
    /// and nothing here ever handed one back: a session that had opened Perl
    /// once carried Perl for the rest of the day. So a document going tells
    /// the set to give up everything no remaining document is read through —
    /// and, just as load-bearing, to keep what one still is, whether that is
    /// its own language or one embedded in it.
    /// A syntax kept ready is warmed with nothing open in it, and closing
    /// every document does not give it back; a name nothing answers to is
    /// passed over rather than kept as something.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_kept_syntax_is_warm_and_stays() {
        if crate::syntax::sublime::without_sublimes_definitions("a_kept_syntax_is_warm_and_stays") {
            return;
        }
        let mut syntaxes = Syntaxes::load();
        let mut kept = Kept { names: vec!["JavaScript".into(), "No Such Syntax".into()], ..Default::default() };
        kept.resolve(&syntaxes);
        assert_eq!(kept.indices.len(), 1, "the unknown name is not kept");
        let js = kept.indices[0];
        assert!(!syntaxes.materialized()[js]);
        syntaxes.warm(&kept.cold);
        assert!(syntaxes.materialized()[js]);
        let docs: HashMap<DocId, DocCache> = HashMap::new();
        forget_unused(&mut syntaxes, &docs, &[js], &mut Vec::new(), 0, &kept.indices);
        assert!(syntaxes.materialized()[js], "a kept syntax was given back");
        forget_unused(&mut syntaxes, &docs, &[], &mut Vec::new(), 0, &[]);
        assert!(!syntaxes.materialized()[js], "an unkept one is not held");
    }

    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_language_nobody_has_open_is_given_back() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "a_language_nobody_has_open_is_given_back",
        ) {
            return;
        }
        let mut syntaxes = Syntaxes::load();
        let mut docs: HashMap<DocId, DocCache> = HashMap::new();
        let mut keys = slotmap::SlotMap::<DocId, ()>::with_key();
        let (rust, page) = (keys.insert(()), keys.insert(()));

        fn colour(
            syntaxes: &Syntaxes,
            docs: &mut HashMap<DocId, DocCache>,
            doc: DocId,
            source: &str,
            language: Language,
        ) {
            let mut req = Box::new(HighlightRequest {
                tab_width: 4,
                doc,
                version: 1,
                language,
                path: None,
                syntax_choice: None,
                text: Rope::from_str(source),
                dirty: Dirty::CLEAN,
                window: (0, 4),
                reach: usize::MAX,
                segments: Vec::new(),
                prose_scopes: String::new(),
                skip_scopes: String::new(),
                prose_syntaxes: Vec::new(),
                drawn: false,
                color_scopes: String::new(),
                embeds: crate::user::settings::Settings::default().embeds(),
            });
            let mut walk = None;
            loop {
                match highlight(syntaxes, docs, req, walk, &mut slice()) {
                    Pass::Done(..) => return,
                    Pass::More(more, part) => (req, walk) = (more, Some(part)),
                    Pass::Preview { req: more, walk: part, .. } => (req, walk) = (more, part),
                }
            }
        }
        colour(&syntaxes, &mut docs, rust, "fn main() { let x = 1; }\n", Language::Rust);
        colour(
            &syntaxes,
            &mut docs,
            page,
            "<html><script>var x = 1;</script></html>\n",
            Language::Html,
        );

        // The page needed more than one definition — that is the case a name
        // alone could never work out, and the reason `uses` is measured rather
        // than derived.
        let embedded = docs[&page].uses.clone();
        assert!(
            embedded.len() > 1,
            "an HTML page with a script in it unpacked only {embedded:?}"
        );

        // Nothing goes while both are open.
        let mut recent = Vec::new();
        assert_eq!(forget_unused(&mut syntaxes, &docs, &[], &mut recent, 0, &[]), 0);

        // Rust closes with room kept for it: nothing goes.
        let rust_uses = docs[&rust].uses.clone();
        docs.remove(&rust);
        assert_eq!(forget_unused(&mut syntaxes, &docs, &rust_uses, &mut recent, KEPT_CLOSED, &[]), 0);
        assert_eq!(recent, rust_uses.iter().copied().filter(|at| !embedded.contains(at)).collect::<Vec<_>>());

        // With no room, Rust goes, and everything the page reads through stays.
        assert!(forget_unused(&mut syntaxes, &docs, &[], &mut recent, 0, &[]) > 0);
        assert!(recent.is_empty());
        for index in &embedded {
            assert!(
                syntaxes.materialized()[*index],
                "the page still needs {index} and it was given back"
            );
        }
        for index in rust_uses.iter().filter(|at| !embedded.contains(at)) {
            assert!(
                !syntaxes.materialized()[*index],
                "nothing has {index} open and it is still unpacked"
            );
        }

        // And a definition given back is unpacked again by the next pass that
        // needs it — the cost of a wrong guess is one unpack, never an answer.
        colour(&syntaxes, &mut docs, rust, "fn main() { let x = 1; }\n", Language::Rust);
        for index in &rust_uses {
            assert!(syntaxes.materialized()[*index], "{index} did not come back");
        }

        // A document that is told it is a different language stops holding the
        // one it used to be. Without this, a file coloured as Perl once and
        // then set to Plain Text from the status bar went on paying for Perl
        // for as long as it stayed open.
        let was = docs[&rust].uses.clone();
        let mut req = Box::new(HighlightRequest {
                tab_width: 4,
            doc: rust,
            version: 2,
            language: Language::Rust,
            path: None,
            // The status bar's menu, for this one file.
            syntax_choice: Some(std::sync::Arc::from("Plain Text")),
            text: Rope::from_str("fn main() { let x = 1; }\n"),
            dirty: Dirty::CLEAN,
            window: (0, 1),
                reach: usize::MAX,
            segments: Vec::new(),
            prose_scopes: String::new(),
            skip_scopes: String::new(),
            prose_syntaxes: Vec::new(),
            drawn: false,
            color_scopes: String::new(),
            embeds: crate::user::settings::Settings::default().embeds(),
        });
        let mut walk = None;
        loop {
            match highlight(&syntaxes, &mut docs, req, walk, &mut slice()) {
                Pass::Done(..) => break,
                Pass::More(more, part) => (req, walk) = (more, Some(part)),
                    Pass::Preview { req: more, walk: part, .. } => (req, walk) = (more, part),
            }
        }
        let now = docs[&rust].uses.clone();
        assert!(
            was.iter().any(|index| !now.contains(index)),
            "it is Plain Text now and still filed under {was:?}"
        );
        forget_unused(&mut syntaxes, &docs, &[], &mut Vec::new(), 0, &[]);
        for index in was.iter().filter(|at| !now.contains(at) && !embedded.contains(at)) {
            assert!(
                !syntaxes.materialized()[*index],
                "nothing is read through {index} any more and it is still unpacked"
            );
        }
    }

    /// And when the answer arrives on a *later line*, the lines already
    /// coloured are coloured again.
    ///
    /// A `branch_point` that resolves across a line boundary is the shape
    /// `ParseLineOutput::replayed` exists for: the parser rewinds, re-reads the
    /// lines it had already handed back, and returns a new `ops` for each of
    /// them. This used to be dropped here — with a comment saying so — and the
    /// lines above the resolution kept the reading the parser had abandoned.
    ///
    /// It is not a rare shape: over upstream's corpus it is 427 lines in
    /// Markdown, 288 in JavaScript, 96 in C#, 49 in Python, 41 in ShellScript.
    ///
    /// Here the `(` opens what could be a group or a parameter list, and only
    /// the `=>` two lines below settles it. `a` and `b` are parameters, and
    /// nothing on their own lines says so.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_branch_that_resolves_on_a_later_line_recolours_the_ones_above() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "a_branch_that_resolves_on_a_later_line_recolours_the_ones_above",
        ) {
            return;
        }
        let source = "const f = (\n  a,\n  b\n) => a + b;\n";
        let map = map_of(source, Language::TypeScript, (0, 4));
        for line in [1, 2] {
            assert!(
                has(&map, line, "meta.function.parameters"),
                "line {line} kept the reading the parser gave up: {:?}",
                runs(&map, line)
            );
        }
        // And the correction did not leave the lines after it standing on the
        // stack the abandoned reading built.
        assert!(
            has(&map, 3, "meta.function"),
            "the line that settled it lost the function: {:?}",
            runs(&map, 3)
        );
        // The branch opens on line 0, which is the first line the correction
        // names: redrawn from the stack after it, the file scope came twice.
        for line in 0..4 {
            for run in runs(&map, line) {
                let roots = run.split(' ').filter(|scope| *scope == "source.ts").count();
                assert_eq!(roots, 1, "line {line}: {run}");
            }
        }
    }

    /// The same, in CSS, where it is the difference between a page of colour
    /// and a page of `invalid.illegal`: inside a block, `a.x {` is a selector
    /// and `color:` is a property, and both are behind one branch point.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn css_tells_a_property_from_a_selector() {
        let source = "@media screen {\n  a.x { color: red; }\n}\n";
        let map = map_of(source, Language::Css, (0, 3));
        assert!(
            has(&map, 1, "support.type.property-name"),
            "`color` was not read as a property: {:?}",
            runs(&map, 1)
        );
        assert!(
            has(&map, 1, "meta.selector"),
            "`a.x` was not read as a selector: {:?}",
            runs(&map, 1)
        );
        assert!(
            !has(&map, 1, "invalid.illegal"),
            "something was rejected outright: {:?}",
            runs(&map, 1)
        );
    }

    /// A window is the lines asked for, and a line outside it answers empty
    /// rather than wrongly.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_window_covers_what_was_asked_for_and_no_less() {
        let source = "fn a() {}\n".repeat(1000);
        let map = map_of(&source, Language::Rust, (500, 520));
        assert!(map.covers(500, 520, 0));
        assert!(!runs(&map, 500).is_empty());
        assert!(runs(&map, 999).is_empty(), "outside the window");
    }

    /// Resuming from a checkpoint has to give the same answer as reading from
    /// the top. A line inside a triple-quoted string is the case that catches
    /// a state machine resumed in the wrong place: nothing about the line
    /// itself says it is a string, only the state it was reached in.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_resumed_window_matches_one_read_from_the_top() {
        let mut source = String::from("x = 1\n");
        source.push_str(&"# filler\n".repeat(600));
        source.push_str("s = \"\"\"\nstill inside the string\n\"\"\"\n");
        // Line 601 opens the string; 602 is inside it and looks like prose.
        let line = 602;

        let whole = map_of(&source, Language::Python, (0, 610));
        assert!(all_are(&whole, line, "string"), "{:?}", runs(&whole, line));

        // A cold worker walked to the bottom first, which is what lays the
        // checkpoints down; the second ask is the one that resumes from one.
        let mut worker = Worker::new();
        worker.ask(&source, Language::Python, (0, 40), 0);
        let laid = worker.checkpoints();
        assert!(laid >= 1);
        let window = worker.ask(&source, Language::Python, (line, line + 1), usize::MAX);
        assert!(worker.checkpoints() > laid, "no checkpoints on the way down");
        assert_eq!(runs(&window, line), runs(&whole, line));

        // And once they exist, the window really does resume from one rather
        // than reading the file again.
        let resumed = worker.ask(&source, Language::Python, (line, line + 1), usize::MAX);
        assert!(all_are(&resumed, line, "string"), "{:?}", runs(&resumed, line));
    }

    /// A walk into a region no checkpoint covers is handed back at the end of
    /// its slice and resumed, and what comes out the far end is what one long pass would
    /// have produced. The colours are the point: a pass that resumed from its
    /// own checkpoint in the wrong place would colour the far window as if the
    /// text above it were not there.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_long_walk_is_taken_in_bounded_pieces() {
        // A string opened at the top and closed at the bottom: every line
        // between is a string only because of what came thousands of lines
        // above it, so nothing but a correctly resumed walk can colour it.
        let mut source = String::from("s = \"\"\"\n");
        source.push_str(&"still inside the string\n".repeat(SLICE_LINES * 3));
        source.push_str("\"\"\"\nx = 1\n");
        let line = SLICE_LINES * 3 - 4;

        let mut worker = Worker::new();
        let (map, passes) = worker.passes(&source, Language::Python, (line, line + 2), 0, "", "");
        assert!(all_are(&map, line, "string"), "{:?}", runs(&map, line));
        // Three budgets of catch-up, so it cannot have been done in one; and
        // the number of pieces is the distance over the budget, not more.
        assert!((3..=5).contains(&passes), "{passes} passes");

        // The same window again is one pass now — the checkpoints the walk
        // laid down are its progress, and they survived it.
        let (again, passes) = worker.passes(&source, Language::Python, (line, line + 2), usize::MAX, "", "");
        assert_eq!(passes, 1, "a walk that had already arrived went again");
        assert!(all_are(&again, line, "string"), "{:?}", runs(&again, line));

        // And a window a stride away is one pass: a viewport fits in a slice.
        let (near, passes) = worker.passes(&source, Language::Python, (line - 200, line - 198), usize::MAX, "", "");
        assert_eq!(passes, 1);
        assert!(all_are(&near, line - 200, "string"));
    }

    /// A `fail` that re-reads lines across a checkpoint drops it, and the walk
    /// goes on laying new ones past the gap. It used to stop laying them, so
    /// every pass restarted below the gap and a far window was never reached.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_rewind_across_a_checkpoint_does_not_stop_the_walk() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "a_rewind_across_a_checkpoint_does_not_stop_the_walk",
        ) {
            return;
        }
        // Five lines a block, so some block straddles every stride boundary.
        let source = "const f = (\n  a,\n  b,\n  c\n) => a;\n".repeat(SLICE_LINES);
        let line = SLICE_LINES * 4;
        let mut worker = Worker::new();
        let (map, passes) = worker.passes(&source, Language::TypeScript, (line, line + 5), 0, "", "");
        assert!(passes <= 5, "{passes} passes");
        assert!(worker.checkpoints() >= line / STRIDE * 3 / 4, "{} checkpoints", worker.checkpoints());
        let at = (line..line + 5).find(|at| at % 5 == 1).unwrap();
        assert!(has(&map, at, "meta.function.parameters"), "{:?}", runs(&map, at));
    }

    /// An edit invalidates what is below it and keeps what is above: the cost
    /// of typing on the last line of a long file is not the long file.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_edit_keeps_the_checkpoints_above_it() {
        let source = "fn a() {}\n".repeat(2000);
        let mut worker = Worker::new();
        worker.ask(&source, Language::Rust, (1900, 1920), 0);
        let all = worker.checkpoints();
        assert!(all > 10, "only {all} checkpoints over 2000 lines");

        // An edit on line 1900 cannot change what line 100 is inside of.
        worker.ask(&source, Language::Rust, (1900, 1920), 1900);
        assert_eq!(worker.checkpoints(), all);

        // An edit at the top throws the rest away.
        worker.ask(&source, Language::Rust, (0, 20), 0);
        assert_eq!(worker.checkpoints(), 1);
    }

    /// The hover popup that started all this: a composed document whose
    /// fenced block is TypeScript and whose prose is markdown, each coloured
    /// by its own syntax.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_composed_document_colours_each_segment_with_its_own_syntax() {
        let source = "function greet(name: string): void\n\nGreets **someone**.\n";
        let segments = vec![
            Segment {
                start_line: 0,
                end_line: 1,
                language: Language::TypeScript,
                            ..Default::default()
            },
            Segment {
                start_line: 1,
                end_line: 3,
                language: Language::Markdown,
                            ..Default::default()
            },
        ];
        let syntaxes = Syntaxes::load();
        let map = highlight_segments(&syntaxes, &Rope::from_str(source), &segments, (0, usize::MAX), &embeds());
        for wanted in ["keyword", "entity.name.function", "support.type"] {
            assert!(
                has(&map, 0, wanted),
                "the signature has no {wanted}: {:?}",
                runs(&map, 0)
            );
        }
    }

    /// What a server writes that no grammar reads as it is: a tag before a
    /// declaration, a field with no struct, a method under a bare trait. And
    /// what is between backticks, which is code inside prose.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_answers_code_is_read_as_what_it_is() {
        let syntaxes = Syntaxes::load();
        let colour = |markdown: &str| {
            let rendered = crate::syntax::markdown::render(markdown, Language::Rust, None);
            highlight_segments(&syntaxes, &Rope::from_str(&rendered.text), &rendered.segments, (0, usize::MAX), &embeds())
        };
        let map = colour("```ts\n(method) Array<number>.map(f: F): T (+1 overload)\n```");
        for wanted in ["comment", "support.class", "entity.name.function", "variable.parameter"] {
            assert!(has(&map, 0, wanted), "no {wanted}: {:?}", runs(&map, 0));
        }
        assert!(has(&colour("```rust\nx: f32\n```"), 0, "storage.type"));
        assert!(has(&colour("```rust\npub trait Iterator\npub fn next(&mut self)\n```"), 1, "entity.name.function"));
        let map = colour("A `Vec<u8>` of `names`.");
        assert!(has(&map, 0, "markup.raw.inline"), "{:?}", runs(&map, 0));
        assert!(has(&map, 0, "support.type"), "{:?}", runs(&map, 0));
        assert!(!has(&map, 0, "variable.other"), "{:?}", runs(&map, 0));
        // A syntax no language here has a row for.
        assert!(!map.stacks.is_empty());
        assert!(has(&colour("```sql\nSELECT 1\n```"), 0, "keyword"));
    }

    /// A tab of results: each block coloured as the file it is from, named by
    /// its path, and only the runs that reach the window are read.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_results_block_is_coloured_as_its_file() {
        let source = "/p/a.rs:\nfn main() {}\n..\nlet x = 1;\n";
        let rust = Some(std::sync::Arc::from(std::path::Path::new("/p/a.rs")));
        let segments = vec![
            Segment { start_line: 0, end_line: 1, name: Some("Find Results".into()), ..Default::default() },
            Segment { start_line: 1, end_line: 2, path: rust.clone(), ..Default::default() },
            Segment { start_line: 2, end_line: 3, name: Some("Find Results".into()), ..Default::default() },
            Segment { start_line: 3, end_line: 4, path: rust, ..Default::default() },
        ];
        let syntaxes = Syntaxes::load();
        let map = highlight_segments(&syntaxes, &Rope::from_str(source), &segments, (3, 4), &embeds());
        assert_eq!((map.first, map.lines.len()), (3, 1), "only the window is answered");
        assert!(has(&map, 3, "keyword"), "{:?}", runs(&map, 3));
        let map = highlight_segments(&syntaxes, &Rope::from_str(source), &segments, (0, 4), &embeds());
        assert!(has(&map, 1, "entity.name.function"), "{:?}", runs(&map, 1));
    }

    /// A segment's parse counts its lines from its own first one, so a
    /// correction is matched to the line it names there, not in the document.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_composed_segment_takes_corrections_for_its_own_lines() {
        let source = "Adds two.\n\nconst f = (\n  a,\n  b\n) => a + b;\n";
        let segments = vec![
            Segment {
                start_line: 0,
                end_line: 2,
                language: Language::Markdown,
                            ..Default::default()
            },
            Segment {
                start_line: 2,
                end_line: 6,
                language: Language::TypeScript,
                            ..Default::default()
            },
        ];
        let syntaxes = Syntaxes::load();
        let map = highlight_segments(&syntaxes, &Rope::from_str(source), &segments, (0, usize::MAX), &embeds());
        for line in [3, 4] {
            assert!(
                has(&map, line, "meta.function.parameters"),
                "line {line} kept the reading the parser gave up: {:?}",
                runs(&map, line)
            );
        }
        for line in 2..6 {
            for run in runs(&map, line) {
                let roots = run.split(' ').filter(|scope| *scope == "source.ts").count();
                assert_eq!(roots, 1, "line {line}: {run}");
            }
        }
    }

    /// A fenced block inside a real markdown *file* is coloured too, because
    /// the Markdown definition embeds the language its fence names. No
    /// segments, no injection machinery of ours.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn markdown_colours_the_code_it_fences() {
        if crate::syntax::sublime::without_sublimes_definitions("markdown_colours_the_code_it_fences") {
            return;
        }
        let source = "text\n\n```rust\nfn main() {}\n```\n";
        let map = map_of(source, Language::Markdown, (0, 6));
        assert!(
            has(&map, 3, "keyword.declaration.function"),
            "fenced rust uncoloured: {:?}",
            runs(&map, 3)
        );
    }

    /// The checker is given the prose and nothing else: the comment is prose,
    /// the code beside it is not, and the run stops where the comment does.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn prose_runs_cover_the_comment_and_not_the_code() {
        let source = "let x = 1; // a sentence here\n";
        let map = Worker::new().ask_prose(source, Language::Rust, (0, 1), 0, "comment", "");
        assert_eq!(map.prose.len(), 1, "{:?}", map.prose);
        let run = &map.prose[0];
        assert_eq!(run.line, 0);
        let text: String = source.chars().skip(run.start as usize).take((run.end - run.start) as usize).collect();
        assert_eq!(text, "// a sentence here");
    }

    /// The colourer decides which syntaxes' prose is looked for, since it is
    /// the one that knows the syntax on a document's first request.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn prose_is_looked_for_only_in_a_syntax_that_is_checked() {
        let source = "let x = 1; // a sentence here\n";
        let mut worker = Worker::new();
        let mut req = worker.request(source, Language::Rust, (0, 1));
        arrived(&mut worker.docs, &mut [], worker.doc, req.version, &req.text, &Dirty::ALL);
        req.prose_scopes = "comment".into();
        req.prose_syntaxes = vec!["Markdown".into()];
        let mut walk = None;
        let map = loop {
            match highlight(&worker.syntaxes, &mut worker.docs, req, walk, &mut slice()) {
                Pass::Done(map, ..) => break map,
                Pass::More(more, part) => (req, walk) = (more, Some(part)),
                    Pass::Preview { req: more, walk: part, .. } => (req, walk) = (more, part),
            }
        };
        assert!(map.prose.is_empty(), "{:?}", map.prose);
    }

    /// `skip_scopes` wins over `scopes`, which is the whole of how a markdown
    /// file is checked without its fenced code being checked.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_skipped_scope_is_not_prose_however_it_is_covered() {
        let source = "A paragraph of prose.\n\n```\nlet code = 1;\n```\n";
        let scopes = "text.html.markdown";
        let mut worker = Worker::new();
        let all = worker.ask_prose(source, Language::Markdown, (0, 5), 0, scopes, "");
        let fenced = |map: &HighlightMap| map.prose.iter().any(|p| p.line == 3);
        assert!(fenced(&all), "the fence is inside the markdown: {:?}", all.prose);

        let mut worker = Worker::new();
        let some = worker.ask_prose(source, Language::Markdown, (0, 5), 0, scopes, "markup.raw");
        assert!(!fenced(&some), "the code was checked anyway: {:?}", some.prose);
        assert!(some.prose.iter().any(|p| p.line == 0), "the prose went too");
    }

    /// Nothing to look for is nothing done: a file nobody is checking pays
    /// for none of this.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn no_scopes_means_no_prose() {
        let source = "// a sentence here\n";
        let map = Worker::new().ask_prose(source, Language::Rust, (0, 1), 0, "", "");
        assert!(map.prose.is_empty());
    }

    /// A colour run is the *whole* value, however many tokens the grammar
    /// broke it into. That is the whole reason the runs are merged: the
    /// scope that says "a colour lives here" is on `rgb`, and the arguments
    /// carry nothing but `meta.function-call` — so a run that stopped at the
    /// token boundary would be three characters of function name and no
    /// colour at all.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_colour_run_is_the_whole_value() {
        let mut worker = Worker::new();
        worker.color_scopes = crate::user::settings::DEFAULT_COLOR_SCOPES.to_string();
        let source = "a {\n  color: rgb(255, 136, 0);\n  border: 1px solid red;\n  --x: #f80;\n}\n";
        let map = worker.ask(source, Language::Css, (0, 5), 0);

        let text = |c: &Colored| {
            let line: String = source.lines().nth(c.line).unwrap().to_string();
            line.chars()
                .skip(c.start as usize)
                .take((c.end - c.start) as usize)
                .collect::<String>()
        };
        let found: Vec<String> = map.colors.iter().map(text).collect();
        assert_eq!(found, ["rgb(255, 136, 0)", "red", "#f80"]);
        // And each of them says what it says, whichever notation it is in.
        assert!(map.colors.iter().all(|c| c.value.rgba[3] == 255));
        assert_eq!(map.colors[0].value.rgba, [255, 136, 0, 255]);
        assert_eq!(map.colors[1].value.rgba, [255, 0, 0, 255]);
        assert_eq!(map.colors[2].value.rgba, [255, 136, 0, 255]);
    }

    /// `1px` sits in the same property value as the colour beside it, and
    /// `url(…)` is the same kind of function call as `rgb(…)`. The selector
    /// cannot tell them apart and is not asked to: what is not a colour is
    /// thrown out when the text is read.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn what_the_selector_catches_and_is_not_a_colour_is_dropped() {
        let mut worker = Worker::new();
        worker.color_scopes = crate::user::settings::DEFAULT_COLOR_SCOPES.to_string();
        let source = "a {\n  background: url(x.png) no-repeat;\n  width: calc(100% - 4px);\n}\n";
        let map = worker.ask(source, Language::Css, (0, 4), 0);
        assert!(map.colors.is_empty(), "{:?}", map.colors);
    }

    /// Nobody showing swatches means nothing is looked for — the selector is
    /// empty, and the walk does not even ask the scope stack.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn no_scopes_means_no_colours() {
        let source = "a { color: #f80; }\n";
        let map = Worker::new().ask(source, Language::Css, (0, 1), 0);
        assert!(map.colors.is_empty());
    }

    /// Two that open or close a block are told apart; two of anything else are one run.
    #[test]
    fn two_brackets_side_by_side_are_two() {
        let scope = |name: &str| Scope::new(name).unwrap();
        for (name, runs) in [("markup.heading.1", vec![(0, 1), (1, 2), (2, 3)]), ("punctuation.other", vec![(0, 2), (2, 3)])] {
            let mut marker = Marker::new(std::sync::Arc::new(crate::syntax::blocks::AllRules::of(&Default::default())));
            let mut stack = ScopeStack::new();
            stack.push(scope("text"));
            let ops = [(0, ScopeStackOp::Push(scope(name))), (1, ScopeStackOp::Pop(1)), (1, ScopeStackOp::Push(scope(name))), (2, ScopeStackOp::Pop(1))];
            let mut extras = Extras { prose: None, color: None, marker: Some(&mut marker) };
            let spans = runs_of(Some(&mut Scopes::default()), &mut stack, "}}a", ops.into_iter(), &mut extras);
            assert_eq!(spans.iter().map(|span| (span.start, span.end)).collect::<Vec<_>>(), runs, "{name}");
        }
    }

    /// The lines of `source` that open a block by their scopes, and the block
    /// each line is found to be in.
    fn folding(source: &str, language: Language, at: &[usize]) -> (Vec<usize>, Vec<Option<(usize, usize)>>) {
        let mut worker = Worker::new();
        let heads = worker.ask(source, language, (0, 40), 0).heads;
        let (actions, _kept) = crossbeam_channel::unbounded();
        let found = at.iter().map(|&line| {
            let req = FoldRequest { view: crate::state::tab::TabId(0), lines: vec![(line, false)], text: worker.request(source, language, (0, 40)) };
            let mut job = FoldJob::new(req, &actions);
            // Out of time at every turn, as under a long walk.
            let steps = (0..10_000).take_while(|_| !job.step(&worker.syntaxes, &mut worker.docs, &mut || true)).count();
            assert!(steps < 10_000, "line {line} is never found");
            job.found.first().copied()
        });
        let found = found.collect();
        (heads, found)
    }

    /// Lines far from any window, read a slice at a time, and those there was no
    /// time for.
    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn a_save_hears_which_lines_end_in_a_string() {
        let mut worker = Worker::new();
        let filler = "let a = 1;\n".repeat(500);
        let source = format!("const s = `one  \ntwo  \n`;  \n{filler}const t = `  \n`;\n// a  \nx  \n");
        let (actions, _kept) = crossbeam_channel::unbounded();
        let asked = vec![0, 1, 2, 503, 505, 506];
        let job = |worker: &mut Worker| StringsJob::new(StringsRequest { lines: asked.clone(), text: worker.request(&source, Language::JavaScript, (0, 10)) }, &actions);
        let found = |job: StringsJob| match job.answer() {
            Action::StringsFound { lines, .. } => lines,
            _ => panic!("another answer"),
        };
        let mut whole = job(&mut worker);
        let steps = (0..10_000).take_while(|_| !whole.step(&worker.syntaxes, &mut worker.docs, &mut || true)).count();
        assert!(steps > 1 && steps < 10_000, "{steps}");
        assert_eq!(found(whole), [0, 1, 503]);
        assert_eq!(found(job(&mut worker)), asked, "what is not read may be in one");
    }

    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn a_heading_folds_what_is_under_it() {
        let source = "# One\n\ntext\n\n## Two\n\nmore\n\n### Three\n## Four\n\n```sh\n# no\n```\n\nTitle\n=====\nend\n";
        let (heads, found) = folding(source, Language::Markdown, &[0, 2, 4, 8, 9, 11, 16]);
        assert_eq!(heads, [0, 4, 9, 11, 16]);
        assert_eq!(found, [Some((0, 13)), Some((0, 13)), Some((4, 8)), None, Some((9, 13)), Some((11, 12)), Some((16, 17))]);
    }

    /// Past the window and the run of lines read at a time, both ways.
    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn a_long_section_is_found_from_inside_it() {
        let source = format!("# One\n{}# Two\nend\n", "line\n\n".repeat(400));
        assert_eq!(folding(&source, Language::Markdown, &[0, 700]), (vec![0], vec![Some((0, 799)); 2]));
    }

    /// What the text of a string or the inside of a bracket is indented by says nothing.
    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn a_block_folds_whatever_its_indentation() {
        let python = "x = '''\none\n\ntwo\n'''\ny = 1\n";
        assert_eq!(folding(python, Language::Python, &[0, 5]), (vec![0], vec![Some((0, 3)), None]));
        let script = "f(() => {\na();\nif (b) {\nc();\n}\n});\n";
        assert_eq!(folding(script, Language::JavaScript, &[0, 2, 3]), (vec![0, 2], vec![Some((0, 4)), Some((2, 3)), Some((2, 3))]));
        // Where the indentation of what is inside comes back to the head's.
        let template = "function f() {\n    s = `\ntext\n`;\n    g();\n}\n";
        assert_eq!(folding(template, Language::JavaScript, &[0]), (vec![0], vec![Some((0, 4))]));
        let labels = "void f() {\n    a();\n#ifdef X\n    b();\n#endif\nout:\n    c();\n}\n";
        assert_eq!(folding(labels, Language::Cpp, &[0]), (vec![0], vec![Some((0, 6))]));
        let toml = "[a]\nb = 1\n\n[c]\nd = 2\n";
        assert_eq!(folding(toml, Language::Toml, &[0, 4]), (vec![0, 3], vec![Some((0, 1)), Some((3, 4))]));
    }

    /// By its own language's rules, in a page, a fence or a template.
    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn what_is_embedded_folds_as_its_language_does() {
        let page = "<p>\n<script>\nf(() => {\na();\n});\n</script>\n<style>\na {\ncolor: red;\n}\n</style>\n</p>\n";
        let (heads, found) = folding(page, Language::Html, &[2, 3, 7, 8]);
        assert!([2, 7].iter().all(|line| heads.contains(line)), "{heads:?}");
        assert_eq!(found, [Some((2, 3)), Some((2, 3)), Some((7, 8)), Some((7, 8))]);

        let fenced = "# One\n\n```js\nif (a) {\nb();\n}\n```\n\n```python\nx = '''\none\n'''\n```\n# Two\nend\n";
        let (heads, found) = folding(fenced, Language::Markdown, &[3, 4, 5, 9, 1]);
        assert_eq!(heads, [0, 2, 3, 8, 9, 13]);
        assert_eq!(found, [Some((3, 4)), Some((3, 4)), Some((2, 5)), Some((9, 10)), Some((0, 12))]);
    }

    /// What draws a line sees none of what is kept to fold it.
    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn a_line_break_is_no_run_of_colour() {
        let map = map_of("# One\n\ntext\n", Language::Markdown, (0, 3));
        assert!(map.lines.iter().flatten().all(|span| span.start < span.end), "{:?}", map.lines);
    }

    /// The scope stack is what every colour is decided from, so asking for it
    /// has to answer with the *innermost* scope at that exact character, not
    /// with the scope of the line or of the file.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_scope_is_reported_where_the_caret_stands() {
        let mut worker = Worker::new();
        let source = "fn main() {\n    let s = \"text\";\n}\n";

        // Inside the string on line 2 — the `e` of "text".
        let inside = source.find("text").unwrap() + 1;
        let scopes = worker.scope(source, Language::Rust, inside);
        assert!(
            scopes.iter().any(|s| s.starts_with("string")),
            "not in a string: {scopes:?}"
        );

        // The keyword at the top of the file is not.
        let scopes = worker.scope(source, Language::Rust, 1);
        assert!(
            scopes.first().is_some_and(|s| s.starts_with("source")),
            "the outermost scope is the source: {scopes:?}"
        );
        assert!(
            !scopes.iter().any(|s| s.starts_with("string")),
            "a keyword is not a string: {scopes:?}"
        );
    }

    /// A key is a key, not a string that happens to sit on the left.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_json_key_reads_as_a_key() {
        let map = map_of("{\n  \"name\": \"value\"\n}\n", Language::Json, (0, 3));
        assert!(has(&map, 1, "meta.mapping.key"), "no key: {:?}", runs(&map, 1));
        assert!(has(&map, 1, "meta.mapping.value"), "no value: {:?}", runs(&map, 1));
    }

    /// The table of scope stacks is what every window's scheme has to work
    /// out a colour for, once each — so a stack in it that no span points at
    /// is a colour computed for nothing, and there is one of those per token
    /// if the interning is done a step too early: a token is usually a pop and
    /// a push at the same offset, and the stack between them covers no
    /// characters at all.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_table_holds_no_stack_that_nothing_is_drawn_under() {
        // A window part way down, so the walk that rebuilds the parse state
        // has crossed hundreds of lines whose runs are thrown away. Their
        // stacks used to land in the table all the same, which made it
        // proportional to the document rather than to the window.
        let mut source = String::from("fn main() { let s = \"x\"; } // and a comment\n");
        source.push_str(&"struct S { a: u32 }\nimpl S { fn f(&self) -> u32 { 1 } }\n".repeat(400));
        let map = map_of(&source, Language::Rust, (700, 760));
        let used: std::collections::BTreeSet<u32> = map
            .lines
            .iter()
            .flat_map(|line| line.iter().map(|span| span.scope))
            .collect();
        assert!(!used.is_empty());
        assert_eq!(
            used.len(),
            map.stacks.len(),
            "{} of {} stacks are drawn",
            used.len(),
            map.stacks.len(),
        );
        // And the indices are the table's own, so nothing points off the end.
        assert!(used.iter().all(|scope| (*scope as usize) < map.stacks.len()));
    }

    /// The whole way from text to colour, with nothing stubbed: a real line
    /// of Rust through the real syntax definitions, and the answer handed to
    /// a real scheme. The unit tests either side of this one can both pass
    /// while the two halves disagree about what an index means.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_line_of_rust_comes_out_in_more_than_one_colour() {
        if crate::syntax::sublime::without_sublimes_definitions("a_line_of_rust_comes_out_in_more_than_one_colour") {
            return;
        }
        use crate::user::color_scheme::ColorScheme;
        let map = map_of("let s = \"x\"; // why\n", Language::Rust, (0, 1));
        let colors = ColorScheme::default().palette(&mut Default::default(), &map.stacks);
        assert_eq!(colors.len(), map.stacks.len());

        let color_of = |term: &str| {
            map.line(0)
                .iter()
                .find(|span| stack_of(&map, span).contains(term))
                .map(|span| colors[span.scope as usize])
                .unwrap_or_else(|| panic!("no {term} on the line: {:?}", runs(&map, 0)))
        };
        // `keyword.declaration`, not `storage.type`: Sublime moved every
        // declaring keyword under `keyword` some releases ago, and this test
        // is against the definitions as they are, not as they were.
        let keyword = color_of("keyword.declaration").fg;
        let string = color_of("string.quoted").fg;
        let comment = color_of("comment.line").fg;
        assert_ne!(keyword, string);
        assert_ne!(string, comment);
        assert_ne!(keyword, comment);
    }

    /// Tabs and multi-byte characters are columns, not bytes.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn spans_are_character_columns() {
        let map = map_of("let s = \"héllo\";\n", Language::Rust, (0, 1));
        let inside: Vec<&Span> = map
            .line(0)
            .iter()
            .filter(|span| stack_of(&map, span).contains("string.quoted"))
            .collect();
        // The quotes are punctuation inside the string, so the string is
        // several runs; what it covers is what the columns have to be right
        // about.
        let start = inside.iter().map(|s| s.start).min().expect("a string span");
        let end = inside.iter().map(|s| s.end).max().expect("a string span");
        assert_eq!((start, end), (8, 15), "{:?}", runs(&map, 0));
    }

    /// The formats that are prose by default are named as their definitions
    /// name themselves, and their code and markers are not handed over.
    #[test]
    #[ignore = "loads the compiled syntax set"]
    fn every_format_checked_by_default_gives_its_prose_and_not_its_code() {
        let config = crate::user::language_tool::LanguageTool::default();
        for (name, source, wanted) in [
            (
                "Git Commit",
                "Fix the wording\n\nSome words here.\n# Please enter the message\n#\tmodified:   src/onpath.rs\n",
                &["Fix the wording", "Some words here."][..],
            ),
            (
                "AsciiDoc (Asciidoctor)",
                "= Heading\n\nSome words with `codeword` here.\n\n----\ncodeword = 1\n----\n\nMore words.\n",
                &["Heading", "Some words with", "here.", "More words."],
            ),
            (
                "Textile",
                "h1. Heading\n\nSome words with @codeword@ here.\n\nbc. codeword = 1\n\nMore words.\n",
                &["Heading", "Some words with", "here.", "More words."],
            ),
            (
                "orgmode",
                "* Heading\n\nSome words with ~codeword~ here.\n\n#+BEGIN_SRC emacs-lisp\n(codeword)\n#+END_SRC\n\nMore words.\n",
                &["Heading", "Some words with", "here.", "More words."],
            ),
            (
                "Email",
                "From: Codeword <a@codeword.org>\nMessage-ID: <codeword@x>\nX-Mailer: codeword\nSubject: A subject\n\nSome words here.\n",
                &["A subject", "Some words here."],
            ),
        ] {
            assert!(config.checks_syntax(Some(name)), "{name}");
            let mut worker = Worker::new();
            let text = Rope::from_str(source);
            worker.syntax = Some(name.into());
            let map = worker.ask_prose(source, Language::PlainText, (0, text.len_lines()), 0, &config.scopes, &config.skip_scopes);
            let found: Vec<String> = map
                .prose
                .iter()
                .map(|run| {
                    let start = text.line_to_char(run.line);
                    text.slice(start + run.start as usize..start + run.end as usize).to_string().trim().to_string()
                })
                .filter(|run| !run.is_empty())
                .collect();
            assert_eq!(found, wanted, "{name}");
        }
    }

    /// What the shipped `scopes` and `skip_scopes` actually pick out of a file.
    ///
    /// The two selectors are a paragraph of prose in the settings file and
    /// nothing anybody can check by reading: they are read against a scope
    /// stack a syntax definition built, and the only way to know what they do
    /// is to run one. So this asks with the defaults themselves — the file the
    /// user gets, not a copy of it — and says what came back, which is the
    /// difference between "an HTML page's words are checked" and "we listed
    /// text.html.markdown and thought we had".
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_default_selectors_pick_the_prose_out_of_a_file() {
        let config = crate::user::language_tool::LanguageTool::default();
        let prose = |source: &str, language: Language| -> Vec<String> {
            let mut worker = Worker::new();
            let text = Rope::from_str(source);
            let map = worker.ask_prose(
                source,
                language,
                (0, text.len_lines()),
                0,
                &config.scopes,
                &config.skip_scopes,
            );
            map.prose
                .iter()
                .map(|run| {
                    let start = text.line_to_char(run.line);
                    text.slice(start + run.start as usize..start + run.end as usize).to_string()
                })
                .collect()
        };

        // A page: its own words, and the comments in the script it carries.
        // Not the class on a tag, which is the sort of thing that filled the
        // squiggles with noise.
        let html = prose(
            "<p class=\"box\">Some words here.</p>\n<script>var x = 1; // a note\n</script>\n",
            Language::Html,
        );
        assert_eq!(html, vec!["Some words here.", " a note"]);

        // Markdown: the heading and the sentence, without the markers, the
        // link target, the inline code or the fenced block.
        let markdown = prose(
            "# A heading\n\nSome *text* with `onClick` and [a link](http://x/y) here.\n\n```rust\nlet x = 1; // code\n```\n",
            Language::Markdown,
        );
        assert_eq!(
            markdown,
            vec![" A heading", "Some ", "text", " with ", " and ", "a link", " here."]
        );

        // A program: the comments and the strings, and neither the code around
        // them nor the escape inside them.
        let rust = prose(
            "/// A doc comment.\nfn f() {\n    let s = \"a string with \\n an escape\";\n}\n",
            Language::Rust,
        );
        assert_eq!(rust, vec![" A doc comment.", "a string with ", " an escape"]);

        // A template is both at once, and used to be neither: everything after
        // `<?php` was an embedded scope, and the whole file went unchecked.
        let php = prose(
            "<p>Some words</p>\n<?php\n// a note\n$s = \"a string\";\n?>\n",
            Language::Php,
        );
        assert_eq!(php, vec!["Some words", " a note", "a string"]);

        // A key is a name; the value it holds is text somebody wrote.
        let json = prose("{ \"key\": \"a value here\" }\n", Language::Json);
        assert_eq!(json, vec!["a value here"]);

        // And a file that is prose from end to end is prose from end to end.
        let plain = prose("Just a sentence.\n", Language::PlainText);
        assert_eq!(plain, vec!["Just a sentence."]);
    }
    #[test]
    fn dirty_follows_the_lines_an_edit_moves() {
        // A line typed on line 10: what was 11 on is one further down.
        let mut dirty = Dirty::CLEAN;
        dirty.edited(10, 0, 1);
        assert_eq!(dirty, Dirty { from: 10, to: 12, delta: 1 });
        assert_eq!(dirty.moved(10), None, "the line the edit is on");
        assert_eq!(dirty.moved(11), Some(12));
        // Then three lines joined into one further down: the end of the
        // changes moves to there, and so does everything past it.
        dirty.edited(40, 2, 0);
        assert_eq!(dirty, Dirty { from: 10, to: 41, delta: -1 });
        assert_eq!(dirty.moved(41), None, "one of the lines joined");
        assert_eq!(dirty.moved(43), Some(42));

        // An edit inside what has already changed moves only the end of it.
        let mut dirty = Dirty::CLEAN;
        dirty.edited(5, 0, 3);
        dirty.edited(6, 1, 0);
        assert_eq!(dirty, Dirty { from: 5, to: 8, delta: 2 });

        // And what is not an edit leaves nothing to find again.
        dirty.everything_from(20);
        assert_eq!(dirty.moved(100), None);
    }

    /// What a map says, line by line, in scope names rather than indices into
    /// a table each map interns in its own order.
    fn named(map: &HighlightMap) -> Vec<Vec<(u32, u32, String)>> {
        map.lines
            .iter()
            .map(|spans| {
                spans
                    .iter()
                    .map(|span| {
                        let stack = &map.stacks[span.scope as usize];
                        let names: Vec<String> = stack.iter().map(|scope| scope.build_string()).collect();
                        (span.start, span.end, names.join(" "))
                    })
                    .collect()
            })
            .collect()
    }

    /// Colour `window` of `source` after `dirty`, the way the worker's loop
    /// does: the edits applied as the request arrives, then the passes.
    fn after_edit(worker: &mut Worker, source: &str, dirty: Dirty, window: (usize, usize)) -> HighlightMap {
        after_edit_in(worker, Language::Rust, source, dirty, window)
    }

    pub(super) fn after_edit_in(
        worker: &mut Worker,
        language: Language,
        source: &str,
        dirty: Dirty,
        window: (usize, usize),
    ) -> HighlightMap {
        let mut req = worker.request(source, language, window);
        req.version = 2;
        arrived(&mut worker.docs, &mut [], worker.doc, req.version, &req.text, &dirty);
        let mut walk = None;
        for _ in 0..64 {
            match highlight(&worker.syntaxes, &mut worker.docs, req, walk, &mut slice()) {
                Pass::Done(map, ..) => return map,
                Pass::More(more, part) => (req, walk) = (more, Some(part)),
                    Pass::Preview { req: more, walk: part, .. } => (req, walk) = (more, part),
            }
        }
        panic!("the walk never reached {window:?}")
    }

    /// A line typed at the top of a long file does not cost the file: the walk
    /// finds the state it had before at the first checkpoint below the edit,
    /// and the window at the bottom starts from the checkpoint nearest it.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_edit_at_the_top_keeps_the_checkpoints_below_it() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "an_edit_at_the_top_keeps_the_checkpoints_below_it",
        ) {
            return;
        }
        let body: String = (0..3000).map(|n| format!("fn f{n}() {{ let x = {n}; }}\n")).collect();
        let mut worker = Worker::new();
        worker.ask(&body, Language::Rust, (2900, 2940), 0);
        let laid: Vec<(usize, ParseState)> = worker.docs[&worker.doc]
            .checkpoints
            .iter()
            .skip(1)
            .map(|at| (at.line, at.state.clone()))
            .collect();
        assert!(laid.len() > 10, "the walk to the bottom laid {} checkpoints", laid.len());

        let edited = format!("// a line on top\n{body}");
        let mut dirty = Dirty::CLEAN;
        dirty.edited(0, 0, 1);
        let map = after_edit(&mut worker, &edited, dirty, (2901, 2941));

        // The very same states, one line down: a state laid again by reading
        // the file would have read one more line, and say so.
        let now = &worker.docs[&worker.doc].checkpoints;
        let kept = laid
            .iter()
            .filter(|(line, state)| now.iter().any(|at| at.line == line + 1 && at.state == *state))
            .count();
        assert_eq!(kept, laid.len(), "only {kept} of {} checkpoints survived the edit", laid.len());

        let fresh = Worker::new().ask(&edited, Language::Rust, (2901, 2941), 0);
        assert_eq!(named(&map), named(&fresh));
    }

    /// A line typed in the middle of the window reads that line and no other:
    /// above it the state is unchanged, and below it the walk arrives in the
    /// state the last pass read those lines from, so it takes what they came to.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_line_typed_in_the_window_rereads_only_that_line() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "a_line_typed_in_the_window_rereads_only_that_line",
        ) {
            return;
        }
        let body: Vec<String> = (0..400).map(|n| format!("fn f{n}() {{ let x = {n}; }}\n")).collect();
        let mut worker = Worker::new();
        worker.ask(&body.concat(), Language::Rust, (100, 140), 0);
        let before: Vec<(usize, ParseState)> = worker.docs[&worker.doc]
            .shown
            .iter()
            .filter(|row| row.before.line > 120)
            .map(|row| (row.before.line, row.before.state.clone()))
            .collect();
        assert!(before.len() > 50, "the window kept {} lines", before.len());

        let mut edited = body.clone();
        edited.insert(120, "// typed\n".to_string());
        let mut dirty = Dirty::CLEAN;
        dirty.edited(120, 0, 1);
        let map = after_edit(&mut worker, &edited.concat(), dirty, (100, 140));

        // The very same states one line down: a line read again would have
        // been read by a parser one line further on, and say so.
        let shown = &worker.docs[&worker.doc].shown;
        let reused = before
            .iter()
            .filter(|(line, state)| shown.iter().any(|row| row.before.line == line + 1 && row.before.state == *state))
            .count();
        assert!(reused + 1 >= before.len(), "only {reused} of {} lines below the edit were reused", before.len());

        let fresh = Worker::new().ask(&edited.concat(), Language::Rust, (100, 140), 0);
        assert_eq!(map.first, fresh.first);
        assert_eq!(named(&map), named(&fresh));
    }

    /// A `fail` read from a state an edit moved down names the lines it re-reads
    /// by the parser's own count, which is behind the document by the lines the
    /// edit added; the correction still lands on the lines it is for.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_correction_after_an_edit_above_lands_on_its_own_lines() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "a_correction_after_an_edit_above_lands_on_its_own_lines",
        ) {
            return;
        }
        let body = format!("{}const f = (\n  a,\n  b\n) => a + b;\n", "let x = 1;\n".repeat(600));
        let mut worker = Worker::new();
        worker.ask(&body, Language::TypeScript, (595, 610), 0);

        let edited = format!("{}{body}", "let y = 2;\n".repeat(5));
        let mut dirty = Dirty::CLEAN;
        dirty.edited(0, 0, 5);
        let map = after_edit_in(&mut worker, Language::TypeScript, &edited, dirty, (600, 615));
        for line in [606, 607] {
            assert!(
                has(&map, line, "meta.function.parameters"),
                "line {line} kept the reading the parser gave up: {:?}",
                runs(&map, line)
            );
        }
        let fresh = Worker::new().ask(&edited, Language::TypeScript, (600, 615), 0);
        assert_eq!(named(&map), named(&fresh));
    }

    /// And an edit that does change what follows is read all the way down: the
    /// states before it are never found again, and nothing of them is kept.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_edit_that_changes_what_follows_keeps_nothing_below_it() {
        if crate::syntax::sublime::without_sublimes_definitions(
            "an_edit_that_changes_what_follows_keeps_nothing_below_it",
        ) {
            return;
        }
        let body: String = (0..1000).map(|n| format!("fn f{n}() {{ let x = {n}; }}\n")).collect();
        let mut worker = Worker::new();
        worker.ask(&body, Language::Rust, (900, 940), 0);

        // A comment opened and never closed: every line under it is comment.
        let edited = format!("/*\n{body}");
        let mut dirty = Dirty::CLEAN;
        dirty.edited(0, 0, 1);
        let map = after_edit(&mut worker, &edited, dirty, (901, 941));

        let fresh = Worker::new().ask(&edited, Language::Rust, (901, 941), 0);
        assert_eq!(named(&map), named(&fresh));
        assert!(
            named(&map).iter().flatten().all(|(_, _, scopes)| scopes.contains("comment")),
            "a line under the open comment is coloured as code"
        );
    }

    use std::time::Instant;

    /// How long from "the text is here" to "the window of lines is coloured".
    ///
    /// Not run with the rest — it colours a large file three times over and
    /// says how long it took, which is a measurement rather than an assertion:
    ///
    /// ```text
    /// cargo test --release how_long -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "a measurement, not an assertion"]
    fn how_long_does_the_first_window_take() {
        let source = std::fs::read_to_string("src/state/mod.rs").unwrap();
        let lines = source.lines().count();

        // Cold: the set of definitions, which is paid once per process.
        let t = Instant::now();
        let syntaxes = Syntaxes::load();
        println!("TIMING syntaxes::load          {:>8.2}ms", t.elapsed().as_secs_f64() * 1000.0);
        drop(syntaxes);

        for (what, window) in [("top", (0usize, 60usize)), ("middle", (9000, 9060)), ("bottom", (lines - 60, lines))] {
            let mut worker = Worker::new();
            let t = Instant::now();
            let map = worker.ask(&source, Language::Rust, window, 0);
            let first = t.elapsed().as_secs_f64() * 1000.0;
            let t = Instant::now();
            let again = worker.ask(&source, Language::Rust, window, usize::MAX);
            let second = t.elapsed().as_secs_f64() * 1000.0;
            let colors = crate::user::color_scheme::ColorScheme::default();
            let t = Instant::now();
            let painted = colors.palette(&mut Default::default(), &map.stacks);
            let resolve = t.elapsed().as_secs_f64() * 1000.0;
            let used: std::collections::BTreeSet<u32> = map
                .lines
                .iter()
                .flat_map(|line| line.iter().map(|span| span.scope))
                .collect();
            println!(
                "TIMING window {what:7} first {first:>8.2}ms  again {second:>8.2}ms  \
                 resolve {resolve:>8.2}ms  stacks {} (drawn {}) lines {}",
                map.stacks.len(),
                used.len(),
                map.lines.len(),
            );
            assert_eq!(painted.len(), map.stacks.len());
            let _ = again;
        }
    }

    /// A JSDoc example is coloured as JavaScript, and nothing else in the
    /// comment changes: the ` * `, the prose and the backticks stay the
    /// comment's.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_fenced_example_in_a_doc_comment_is_coloured_in_its_language() {
        let source = "/**\n * Resets `target`.\n *\n * ```js\n * import { reset } from 'pota/store'\n * ```\n */\nlet x = 1\n";
        let map = map_of(source, Language::JavaScript, (0, 9));
        assert!(has(&map, 4, "keyword"), "example uncoloured: {:?}", runs(&map, 4));
        assert!(runs(&map, 4)[0].contains("comment.block.documentation"), "the marker is the comment's: {:?}", runs(&map, 4));
        assert!(!runs(&map, 4).iter().any(|run| run.contains("keyword") && run.contains("comment")), "code drawn as a comment: {:?}", runs(&map, 4));
        for line in [1, 3, 5] {
            assert!(all_are(&map, line, "comment.block.documentation"), "{:?}", runs(&map, line));
            assert!(!has(&map, line, "markup") && !has(&map, line, "text.html.markdown"), "{:?}", runs(&map, line));
        }
        // Past the comment, the file is the file again.
        assert!(!has(&map, 7, "markdown"), "{:?}", runs(&map, 7));
    }

    /// A JSDoc type is a TypeScript type, in JavaScript and TypeScript alike;
    /// the tag, the braces, the name and `{@link}` stay the comment's.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_jsdoc_type_is_coloured_as_a_type() {
        for language in [Language::JavaScript, Language::TypeScript] {
            let source = "/**\n * @param {string|Array<number>} name see {@link Foo}\n * @returns {void}\n */\nlet x = 1\n";
            let map = map_of(source, language, (0, 5));
            assert!(has(&map, 1, "support.type.primitive"), "{language:?}: {:?}", runs(&map, 1));
            assert!(has(&map, 2, "support.type"), "{language:?}: {:?}", runs(&map, 2));
            assert!(!runs(&map, 1).iter().any(|run| run.contains("storage.type") || run.contains("entity.name.type")), "the prime shows: {:?}", runs(&map, 1));
            assert!(runs(&map, 1)[0].contains("comment.block.documentation"), "{:?}", runs(&map, 1));
            let mut worker = Worker::new();
            worker.embeds.jsdoc_types = false;
            let off = worker.ask(source, language, (0, 5), 0);
            assert!(!has(&off, 1, "support.type"), "turned off: {:?}", runs(&off, 1));
        }
    }

    /// The tags of an answer are the comment's in the file, character for
    /// character and in the same scopes, though TypeScript took them apart.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_answers_documentation_is_drawn_as_the_comment_it_is_from() {
        let tags = [
            "@template {{ id?: string | number; [key: string]: any }[]} T",
            "@param {T} initialValue",
            "@param {SignalOptions<T>} [options]",
            "@returns {Signal<T>}",
            "@type {{",
            "    (list: Each<T>, on: string): JSX.Element",
            "}}",
            "@url https://a.b/externalSignal",
        ];
        let source = format!("/**\n{}\n */\nlet x = 1\n", tags.map(|tag| format!(" * {tag}")).join("\n"));
        let said = "```typescript\nfunction externalSignal<T extends {\n    id?: string | number;\n    [key: string]: any;\n}[]>(initialValue: T, options?: SignalOptions<T>): Signal<T>\n```\nIt is `new`.\n\n*@template* `T` — {{ id?: string | number; [key: string]: any }[]}  \n\n*@param* `initialValue`  \n\n*@param* `options`  \n\n  \n\n*@type*  \n{{\n *     (list: Each<T>, on: string): JSX.Element\n * }}  \n\n*@url* — https://a.b/externalSignal";
        let rendered = crate::syntax::markdown::render(said, Language::JavaScript, Some(60));
        let shown: Vec<&str> = rendered.text.lines().collect();
        let first = shown.len() - tags.len();
        assert_eq!(shown[first..], tags, "{}", rendered.text);
        let file = map_of(&source, Language::JavaScript, (0, 12));
        let map = highlight_segments(&Syntaxes::load(), &Rope::from_str(&rendered.text), &rendered.segments, (0, usize::MAX), &embeds());
        for (n, tag) in tags.iter().enumerate() {
            for column in (0..tag.chars().count() as u32).filter(|c| !tag.chars().nth(*c as usize).unwrap().is_whitespace()) {
                assert_eq!(stack_at(&map, first + n, column), stack_at(&file, n + 1, column + 3), "{tag} at {column}");
            }
        }
        assert!(stack_at(&map, first, 13).contains("source.ts"), "the type is not read as one");
        // Signature help writes a call, with types in it.
        let rendered = crate::syntax::markdown::render("```typescript\nmap<T>(list: Each<T>): string\n```", Language::JavaScript, Some(60));
        let map = highlight_segments(&Syntaxes::load(), &Rope::from_str(&rendered.text), &rendered.segments, (0, usize::MAX), &embeds());
        for (word, is) in [("map", "entity.name.function"), ("list", "variable.parameter"), ("Each", "support.class"), ("string", "support.type")] {
            let stack = stack_at(&map, 0, column_of(&rendered.text, 0, word));
            assert!(stack.contains(is), "{word}: {stack}");
        }
    }

    /// A JSDoc type over several lines is one type: every line of it is TypeScript.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_jsdoc_type_over_lines_is_coloured_as_a_type() {
        let source = "/**\n * Doc.\n *\n * @returns {((\n *     template: TemplateStringsArray,\n *     ...values: unknown[]\n * ) => JSX.Element) & {\n *     components: Record<string, JSX.ElementType>\n * }}\n * @url https://example.com\n */\nlet x = 1\n";
        let map = map_of(source, Language::JavaScript, (0, 12));
        for (line, word) in [(4, "TemplateStringsArray"), (5, "unknown"), (6, "Element"), (7, "Record")] {
            let stack = stack_at(&map, line, column_of(source, line, word));
            assert!(stack.contains("source.ts") && !stack.contains("comment"), "{line}: {stack}");
        }
        assert!(!has(&map, 9, "source.ts"), "past the type: {:?}", runs(&map, 9));
        assert!(!has(&map, 11, "source.ts"), "past the comment: {:?}", runs(&map, 11));
    }

    /// A fence that names no language is the file's: rustdoc reads it as Rust.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_bare_fence_in_a_doc_comment_is_the_files_language() {
        let source = "/// ```\n/// let x = 1;\n/// ```\nfn f() {}\n";
        let map = map_of(source, Language::Rust, (0, 4));
        assert!(has(&map, 1, "keyword"), "{:?}", runs(&map, 1));
        assert!(runs(&map, 1)[0].contains("comment.line.documentation"), "{:?}", runs(&map, 1));
        assert!(all_are(&map, 2, "comment.line.documentation"), "{:?}", runs(&map, 2));
        // The fence closed, so the line after it is not code.
        assert!(!has(&map, 3, "markdown"), "{:?}", runs(&map, 3));
    }

    /// A docstring's blank line does not end its Markdown: the fence after it
    /// is still an example.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_fence_after_a_blank_line_in_a_docstring_is_an_example() {
        let source = "def f():\n    \"\"\"Doc.\n\n    ```python\n    import os\n    ```\n    \"\"\"\n";
        let map = map_of(source, Language::Python, (0, 7));
        assert!(has(&map, 4, "keyword"), "{:?}", runs(&map, 4));
    }

    /// Turned off, a doc comment is the comment its definition says it is.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_doc_comment_is_left_alone_when_asked() {
        let source = "/// ```\n/// let x = 1;\n/// ```\n";
        let mut worker = Worker::new();
        worker.embeds.doc_examples = false;
        let map = worker.ask(source, Language::Rust, (0, 3), 0);
        assert!(all_are(&map, 1, "comment.line.documentation"), "{:?}", runs(&map, 1));
    }

    /// A window that starts inside a long doc comment resumes from a
    /// checkpoint that carries Markdown's state, and comes out as the window
    /// read from the top does.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_window_inside_a_doc_comment_matches_one_read_from_the_top() {
        let mut source = String::from("/**\n * ```js\n");
        source.push_str(&" * let a = 1\n".repeat(600));
        source.push_str(" * ```\n */\n");
        let line = 590;

        let whole = map_of(&source, Language::JavaScript, (0, 610));
        assert!(has(&whole, line, "keyword"), "{:?}", runs(&whole, line));

        let mut worker = Worker::new();
        worker.ask(&source, Language::JavaScript, (0, 40), 0);
        let window = worker.ask(&source, Language::JavaScript, (line, line + 1), usize::MAX);
        assert_eq!(runs(&window, line), runs(&whole, line));
        let resumed = worker.ask(&source, Language::JavaScript, (line, line + 1), usize::MAX);
        assert_eq!(runs(&resumed, line), runs(&whole, line));
    }

    /// The stack the character at `column` of `line` is drawn with.
    fn stack_at(map: &HighlightMap, line: usize, column: u32) -> String {
        map.line(line)
            .iter()
            .find(|span| (span.start..span.end).contains(&column))
            .map(|span| stack_of(map, span))
            .unwrap_or_default()
    }

    /// The column `needle` starts at on line `line` of `source`.
    fn column_of(source: &str, line: usize, needle: &str) -> u32 {
        let text = source.lines().nth(line).unwrap();
        text[..text.find(needle).unwrap()].chars().count() as u32
    }

    /// A `gql` template is GraphQL across its lines, drawn as code rather than
    /// as a string, and its `${…}` stays JavaScript.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_tagged_template_is_coloured_in_the_language_its_tag_names() {
        let source = "const q = gql`\n  query GetUser($id: ID!) {\n    user(id: ${id}) { name }\n  }\n`;\nlet x = 1;\n";
        let map = map_of(source, Language::JavaScript, (0, 6));
        let query = stack_at(&map, 1, column_of(source, 1, "query"));
        assert!(query.contains("source.graphql") && !query.contains("string.quoted"), "{query}");
        let field = stack_at(&map, 2, column_of(source, 2, "user"));
        assert!(field.contains("source.graphql"), "{field}");
        let id = stack_at(&map, 2, column_of(source, 2, "id}"));
        assert!(id.contains("meta.interpolation") && !id.contains("graphql"), "{id}");
        assert!(!has(&map, 5, "source.graphql"), "{:?}", runs(&map, 5));
    }

    /// `css` is Sublime's JavaScript's own embedding, and stays the
    /// definition's; `styled.div` is the table's, and comes out CSS too.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_template_the_definition_embeds_is_left_to_it() {
        let source = "const a = css`color: red;`;\nconst B = styled.div`color: red;`;\nconst C = styled(Button)`color: red;`;\n";
        let map = map_of(source, Language::JavaScript, (0, 3));
        let own = stack_at(&map, 0, column_of(source, 0, "color"));
        assert!(own.contains("meta.string.template") && own.contains("source.css.embedded"), "{own}");
        for line in [1, 2] {
            let ours = stack_at(&map, line, column_of(source, line, "color"));
            assert!(ours.contains("source.css") && !ours.contains("meta.string"), "{line}: {ours}");
        }
    }

    /// Two templates on one line are two regions, each in its own language.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn two_templates_on_a_line_are_read_apart() {
        let source = "f(gql`query A { a }`, md`# Title`);\n";
        let map = map_of(source, Language::JavaScript, (0, 1));
        assert!(stack_at(&map, 0, column_of(source, 0, "query")).contains("source.graphql"));
        assert!(stack_at(&map, 0, column_of(source, 0, "Title")).contains("text.html.markdown"));
    }

    /// A `language=sql` comment colours the string after it, on the next line
    /// or on its own, and only that string.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_language_comment_colours_the_string_after_it() {
        let source = "# language=graphql\nq = \"query A { a }\"\nr = \"query A { a }\"\ns = /* language=graphql */ 'query A { a }';\n";
        let map = map_of(source, Language::Python, (0, 3));
        assert!(stack_at(&map, 1, column_of(source, 1, "query")).contains("source.graphql"), "{:?}", runs(&map, 1));
        assert!(!has(&map, 2, "source.graphql"), "{:?}", runs(&map, 2));
        let line = source.lines().nth(3).unwrap();
        let js = map_of(line, Language::JavaScript, (0, 1));
        assert!(stack_at(&js, 0, column_of(line, 0, "query")).contains("source.graphql"), "{:?}", runs(&js, 0));
    }

    /// What the definition embeds or scopes itself is its own, unless
    /// `embed_over_definition` says to read it anyway.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_definitions_own_reading_stands_unless_overridden() {
        let go = "package p\nfunc f() {\n\t//language=css\n\ts := `.a { color: red }`\n}\n";
        let js = "const a = css`color: red;`;\n";
        let doc = "/**\n * ```js\n * @dec class A {}\n * ```\n */\n";
        let mut worker = Worker::new();
        for over in [false, true] {
            worker.embeds.over_definition = over;
            worker.forget_documents();
            let map = worker.ask(go, Language::Go, (0, 5), 0);
            let color = stack_at(&map, 3, column_of(go, 3, "color"));
            assert!(color.contains("source.css") && color.contains("meta.string") != over, "go, over {over}: {color}");
            worker.forget_documents();
            let map = worker.ask(js, Language::JavaScript, (0, 1), 0);
            let color = stack_at(&map, 0, column_of(js, 0, "color"));
            assert!(color.contains("source.css") && color.contains("meta.string") != over, "js, over {over}: {color}");
            worker.forget_documents();
            let map = worker.ask(doc, Language::JavaScript, (0, 5), 0);
            assert!(stack_at(&map, 2, column_of(doc, 2, "class")).contains("keyword"), "{:?}", runs(&map, 2));
            let tag = stack_at(&map, 2, column_of(doc, 2, "dec"));
            assert!(tag.contains("comment.block.documentation") != over, "doc, over {over}: {tag}");
        }
    }

    /// A `language=` comment trailing code belongs to that line, not the next string.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_language_comment_after_code_marks_no_string_below() {
        let source = "let s = 'x' // language=graphql\nlet t = 'query A { a }'\n";
        let map = map_of(source, Language::JavaScript, (0, 2));
        assert!(!has(&map, 1, "source.graphql"), "{:?}", runs(&map, 1));
    }

    /// With no tags and no comments read, a template is a string.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_template_is_left_alone_when_asked() {
        let source = "const q = gql`query A { a }`;\n";
        let mut worker = Worker::new();
        worker.embeds.template_tags = std::sync::Arc::from([]);
        let map = worker.ask(source, Language::JavaScript, (0, 1), 0);
        assert!(!has(&map, 0, "source.graphql"), "{:?}", runs(&map, 0));
    }

    /// A window that starts inside a long template resumes from a checkpoint
    /// carrying the template's parser, and matches the window read from the top.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_window_inside_a_template_matches_one_read_from_the_top() {
        let mut source = String::from("const q = gql`\n");
        source.push_str(&"  query A { a }\n".repeat(600));
        source.push_str("`;\n");
        let line = 590;
        let whole = map_of(&source, Language::JavaScript, (0, 603));
        assert!(has(&whole, line, "source.graphql"), "{:?}", runs(&whole, line));
        let mut worker = Worker::new();
        worker.ask(&source, Language::JavaScript, (0, 40), 0);
        let window = worker.ask(&source, Language::JavaScript, (line, line + 1), usize::MAX);
        assert_eq!(runs(&window, line), runs(&whole, line));
    }

    /// The caret in a template's code reports the code's scopes.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_scope_under_a_caret_in_a_template_is_its_language() {
        let source = "const q = gql`query A { a }`;\n";
        let mut worker = Worker::new();
        let scopes = worker.scope(source, Language::JavaScript, source.find("query").unwrap());
        assert!(scopes.iter().any(|s| s.starts_with("source.graphql")), "{scopes:?}");
    }

    /// A branch settled on a later line corrects the lines above it. Asking for
    /// a scope walks through one as colouring does, and lays the same checkpoints.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_scope_past_a_correction_is_the_one_coloured() {
        let source = "const f = (\n  a,\n  b\n) => a + b;\nlet x = 1;\n".repeat(80);
        let whole = map_of(&source, Language::TypeScript, (0, 400));
        let mut worker = Worker::new();
        for line in [3, 4, 9, 209, 399] {
            let at = Rope::from_str(&source).line_to_char(line);
            let scopes = worker.scope(&source, Language::TypeScript, at);
            assert_eq!(scopes.join(" "), stack_at(&whole, line, 0), "line {line}");
        }
        let after = worker.ask(&source, Language::TypeScript, (300, 340), usize::MAX);
        for line in 300..340 {
            assert_eq!(per_char(&after, line), per_char(&whole, line), "line {line}");
        }
    }

    /// The window can start between the line a branch opens on and the one that
    /// settles it: each line is still drawn once, where it is.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_window_that_starts_inside_a_branch_keeps_its_lines_in_place() {
        let source = format!("{}const f = (\n{}) => a;\nlet x = 1;\n{}", "let y = 'z';\n".repeat(80), "  a,\n".repeat(20), "f(2);\n".repeat(100));
        let whole = map_of(&source, Language::TypeScript, (0, 180));
        for line in [150, 155, 160, 165] {
            let map = map_of(&source, Language::TypeScript, (line, line + 5));
            for at in map.first..line + 5 {
                assert_eq!(per_char(&map, at), per_char(&whole, at), "line {at} of the window at {line}");
            }
        }
    }

    /// Two edits, the second below the first, and nothing read below either in
    /// between: coming back to the old state after the first says nothing of
    /// what is past the second.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_state_past_a_second_edit_is_read_again() {
        let mut text: Vec<&str> = vec!["let a = 1;\n"; 1000];
        let mut worker = Worker::new();
        worker.ask(&text.concat(), Language::Rust, (0, 1000), 0);
        // Away from the lines below, which would be taken as they are.
        worker.ask(&text.concat(), Language::Rust, (0, 5), usize::MAX);
        for (line, now) in [(10, "let b = 2;\n"), (500, "/* open\n")] {
            text[line] = now;
            let mut dirty = Dirty::CLEAN;
            dirty.edited(line, 1, 1);
            arrived(&mut worker.docs, &mut [], worker.doc, 1, &Rope::from_str(&text.concat()), &dirty);
        }
        let map = after_edit(&mut worker, &text.concat(), Dirty::CLEAN, (900, 910));
        assert!(all_are(&map, 905, "comment"), "{:?}", runs(&map, 905));
    }

    /// Whatever was edited and wherever the window went since, what comes out is
    /// what a worker that never saw the text before makes of it.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn edits_and_windows_in_any_order_colour_as_a_first_read_does() {
        let samples: [(Language, &[&str]); 5] = [
            (Language::TypeScript, &["const f = (\n", "  a,\n", ") => a;\n", "`t\n", "`;\n", "/** @type {{\n", " * a: string}} */\n", " * ```\n", "\n", "gql`\n", "{ b }\n", "// language=sql\n", "x = (a, b);\n", "}\n", "f(async <T>(\n"]),
            (Language::Rust, &["/// ```\n", "/// let a = 1;\n", "/// text\n", "/// ===\n", "fn f() {\n", "}\n", "/*\n", "*/\n", "r#\"\n", "\"#;\n", "\n", "let a = b;\n"]),
            (Language::Markdown, &["text\n", "===\n", "```js\n", "```\n", "let a = (\n", ") => b\n", "- a\n", "  b\n", "\n", "| a |\n", "|---|\n", "<div>\n"]),
            (Language::Python, &["def f(\n", "a,\n", "):\n", "\"\"\"\n", ">>> x = 1\n", "```\n", "\n", "x = [\n", "]\n", "'a\\\n", "b'\n"]),
            (Language::CSharp, &["var a = (\n", "b, c\n", ") => d;\n", "class A<\n", "T> {\n", "}\n", "\n", "/// <a>\n", "@\"\n", "\";\n", "a<b\n"]),
        ];
        // xorshift: the same run every time.
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut worker = Worker::new();
        let mut fresh = Worker::new();
        for (language, pieces) in samples {
            for ending in ["\n", "\r\n"] {
                worker.forget_documents();
                let line = |at: usize| pieces[at].replace('\n', ending);
                let mut text: Vec<String> = (0..400).map(|_| line(below(pieces.len()))).collect();
                let mut dirty = Dirty::ALL;
                for step in 0..12 {
                    for _ in 0..below(3) {
                        let at = below(text.len());
                        let removed = below(4).min(text.len() - at - 1);
                        let added: Vec<String> = (0..below(4)).map(|_| line(below(pieces.len()))).collect();
                        dirty.edited(at, removed, added.len());
                        text.splice(at..at + removed, added);
                    }
                    let source = text.concat();
                    let now = std::mem::replace(&mut dirty, Dirty::CLEAN);
                    let from = below(text.len());
                    let window = (from, (from + 1 + below(40)).min(text.len()));
                    fresh.forget_documents();
                    let whole = fresh.ask(&source, language, window, 0);
                    let caret = below(text.len());
                    // A scope asked for carries the edits, as in the editor.
                    arrived(&mut worker.docs, &mut [], worker.doc, 1, &Rope::from_str(&source), &now);
                    if below(3) == 0 {
                        fresh.forget_documents();
                        let at = Rope::from_str(&source).line_to_char(caret);
                        assert_eq!(worker.scope(&source, language, at), fresh.scope(&source, language, at), "{language:?} step {step}, caret on {caret}");
                    }
                    let map = after_edit_in(&mut worker, language, &source, Dirty::CLEAN, window);
                    let pinned = |map: &HighlightMap| map.above.iter().map(|(at, _)| (*at, per_char(map, *at))).collect::<Vec<_>>();
                    assert_eq!(pinned(&map), pinned(&whole), "{language:?} step {step}, over {window:?}");
                    for at in map.first..window.1 {
                        assert_eq!(per_char(&map, at), per_char(&whole, at), "{language:?} step {step}, line {at} of {window:?} in\n{}", text[at.saturating_sub(12)..(at + 6).min(text.len())].concat());
                    }
                }
            }
        }
    }

    /// A command written as a list is JSON, by the name JSON's own definition
    /// has for one (`syntax::untangle`).
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_dockerfiles_list_is_coloured_as_json() {
        let mut worker = Worker::new();
        let source = "FROM a\nCMD [\"b\", \"c\"]\nRUN ls\n";
        let mut req = worker.request(source, Language::PlainText, (0, 3));
        req.syntax_choice = Some("Dockerfile (with bash)".into());
        let Pass::Done(map, ..) = highlight(&worker.syntaxes, &mut worker.docs, req, None, &mut || false) else { panic!("cut") };
        assert!(has(&map, 1, "meta.sequence.json") && has(&map, 1, "string.quoted.double.json"), "{:?}", runs(&map, 1));
        assert!(!has(&map, 2, "meta.sequence.json"), "{:?}", runs(&map, 2));
    }

    /// The lines pinned over a view are coloured wherever they are, as they are
    /// when they are on screen: after a jump, a scroll, and an edit around them.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_line_pinned_over_the_window_has_its_colours() {
        let body = |lines: usize| "        call(\"a\", 1); // b\n".repeat(lines);
        let source = format!("impl A {{\n    fn first(&self) {{\n{}    }}\n    fn second(\n        a: u8) {{\n{}\n{}    }}\n}}\n", body(300), body(300), body(300));
        let lines = source.lines().count();
        let mut whole = Worker::new();
        let whole = whole.ask(&source, Language::Rust, (0, lines), 0);
        let mut worker = Worker::new();
        let pinned = |map: &HighlightMap| map.above.iter().map(|(line, _)| *line).collect::<Vec<_>>();
        for (top, heads) in [(800, vec![0, 303]), (250, vec![0, 1]), (605, vec![0, 303]), (0, vec![])] {
            let map = worker.ask(&source, Language::Rust, (top, top + 40), usize::MAX);
            assert_eq!(pinned(&map), heads, "{top}");
            for line in heads {
                assert!(!per_char(&map, line).is_empty());
                assert_eq!(per_char(&map, line), per_char(&whole, line), "line {line} over {top}");
            }
            let window = map.first..top + 40;
            for line in window {
                assert_eq!(per_char(&map, line), per_char(&whole, line), "line {line}");
            }
        }
        // Kept while nothing they were read from changes, and read again when it does.
        let edited = source.replacen("fn second(", "fn third(", 1);
        let mut dirty = Dirty::CLEAN;
        dirty.edited(303, 1, 1);
        worker.ask(&source, Language::Rust, (800, 840), usize::MAX);
        let map = after_edit(&mut worker, &edited, dirty, (800, 840));
        assert_eq!(map.line(303).iter().map(|span| span.end).max(), Some("    fn third(".len() as u32));
    }

    /// The first pass to finish the window shows it, and those after bring the
    /// lines pinned over it, one at least each.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn lines_pinned_are_brought_in_bounded_passes() {
        let source = format!("impl A {{\n    fn b() {{\n        if c {{\n{}        }}\n    }}\n}}\n", "            d();\n".repeat(400));
        let mut worker = Worker::new();
        // The checkpoints on the way there are laid before.
        worker.ask(&source, Language::Rust, (300, 340), 0);
        worker.docs.get_mut(&worker.doc).unwrap().heads.clear();
        let req = worker.request(&source, Language::Rust, (300, 340));
        let mut previews = 0;
        let (mut req, mut walk) = (req, None);
        let map = loop {
            match highlight(&worker.syntaxes, &mut worker.docs, req, walk, &mut || true) {
                Pass::Done(map, ..) => break map,
                Pass::More(more, part) => (req, walk) = (more, Some(part)),
                Pass::Preview { map, req: more, walk: part, .. } => {
                    previews += 1;
                    assert_eq!(map.above.len(), previews);
                    (req, walk) = (more, part);
                }
            }
        };
        assert_eq!((previews, map.above.len()), (2, 3));
    }

    /// A file's line ending is not part of what its definition reads.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_line_ending_changes_no_colour() {
        for (language, source) in [
            (Language::C, "#define A(x) \\\n  foo(x); \\\n  bar(x)\nint a; // b \\\n still\nint c;\nchar *s = \"a\\\nb\";\nint d;\n"),
            (Language::Bash, "echo a \\\n  -b c\nfoo=1 # x\ncat <<EOF\n$a\nEOF\nls\n"),
            (Language::Python, "x = 'a\\\nb'\ny = \\\n  1  # n\nz = 2\n"),
            (Language::JavaScript, "let a = 'x\\\ny'; // c\nreturn\n1\nlet b = /a/\n"),
            (Language::Markdown, "Title\n=====\n\n```c\nint a;\n```\n\n- a  \n  b\n\n| a |\n|---|\n| b |\n\ntext\n"),
            (Language::Yaml, "a: |\n  b\nc: \"d\n  e\"\n# f\ng: h\n"),
            (Language::Rust, "let a = \"b\\\n  c\"; // d\n/// e\nfn f() {}\n"),
        ] {
            let lines = source.lines().count();
            let unix = map_of(source, language, (0, lines));
            for ending in ["\r\n", "\r"] {
                let other = map_of(&source.replace('\n', ending), language, (0, lines));
                for line in 0..lines {
                    assert_eq!(per_char(&other, line), per_char(&unix, line), "{language:?} line {line} with {ending:?}");
                }
            }
        }
    }

    /// Nor is the mark some programs start a file with.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_byte_order_mark_changes_no_colour() {
        for (language, source) in [
            (Language::C, "#include <a.h>\nint a;\n"),
            (Language::JavaScript, "import a from 'b'; // c\nlet d = 1;\n"),
            (Language::Yaml, "a: b\nc: d\n"),
            // Told by its first line alone.
            (Language::PlainText, "#!/usr/bin/env python3\nimport os\n"),
            (Language::PlainText, "<?xml version=\"1.0\"?>\n<a b=\"c\"/>\n"),
        ] {
            let (plain, marked) = (map_of(source, language, (0, 2)), map_of(&format!("\u{feff}{source}"), language, (0, 2)));
            assert_eq!(per_char(&marked, 0)[1..], per_char(&plain, 0), "{source}");
            assert_eq!(per_char(&marked, 1), per_char(&plain, 1), "{source}");
        }
    }

    /// An empty line has no character in the string, and does not end it.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_template_goes_on_past_an_empty_line() {
        let source = "const q = gql`\n  query A { a }\n\n  query B { b }\n`;\nlet x = 1;\n";
        let map = map_of(source, Language::JavaScript, (0, 6));
        assert!(has(&map, 3, "source.graphql"), "{:?}", runs(&map, 3));
        assert!(!has(&map, 5, "source.graphql"), "{:?}", runs(&map, 5));
    }

    /// Code between backticks on one line opens no fence, so the fence after it is one.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn backticks_closed_on_their_line_open_no_fence_in_a_doc_comment() {
        let source = "/// ```a``` is code\n///\n/// ```\n/// let x = 1;\n/// ```\n/// let prose\n";
        let map = map_of(source, Language::Rust, (0, 6));
        assert!(has(&map, 3, "keyword"), "{:?}", runs(&map, 3));
        assert!(!has(&map, 5, "keyword"), "{:?}", runs(&map, 5));
    }

    /// Asking what is under the caret answers what it is coloured as: code.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_scope_under_a_caret_in_a_doc_example_names_both() {
        let source = "/// ```\n/// let x = 1;\n/// ```\n";
        let mut worker = Worker::new();
        let at = source.find("let").unwrap();
        let scopes = worker.scope(source, Language::Rust, at);
        assert!(!scopes.iter().any(|s| s.starts_with("comment")), "{scopes:?}");
        assert!(scopes.iter().any(|s| s.starts_with("keyword")), "{scopes:?}");
    }

}

/// What a line of colouring actually costs, in microseconds.
///
/// `#[ignore]`d and run by name (`make bench`): it is a measurement, not an
/// assertion, and a number that moves with the machine it is taken on has no
/// business failing a test run. The point of having it in the tree at all is
/// that "this made highlighting faster" is a claim somebody can check.
///
/// The document is synthetic on purpose — a real file would make the number
/// depend on which file — and it is walked from cold, with no checkpoints, so
/// what is measured is the state machine and not the cache in front of it.
#[cfg(test)]
mod bench {
    use super::tests::Worker;
    use super::*;

    const BLOCK: &str = r#"
/// A doc comment with some words in it.
pub fn compute(values: &[u32], label: &str) -> Result<Vec<String>, Error> {
    let mut out: Vec<String> = Vec::with_capacity(values.len());
    for (index, value) in values.iter().enumerate() {
        if *value > 0x100 && !label.is_empty() {
            out.push(format!("{label}[{index}] = {value:#x}"));
        } else {
            out.push(String::from("nothing here")); // a trailing note
        }
    }
    match out.len() {
        0 => Err(Error::Empty),
        n if n < 10 => Ok(out),
        _ => Ok(out.split_off(10)),
    }
}
"#;

    fn timed(language: Language, source: &str) -> (usize, f64) {
        let lines = Rope::from_str(source).len_lines();
        // Once over the whole text, so every regex it reaches is compiled: that
        // is once a pattern for the process, not a line's cost. The same worker
        // is timed, since a new one loads a set of its own with nothing compiled.
        let mut worker = Worker::new();
        worker.ask(source, language, (0, lines), 0);
        worker.forget_documents();
        let start = std::time::Instant::now();
        let map = worker.ask(source, language, (0, lines), 0);
        let elapsed = start.elapsed();
        assert!(!map.lines.is_empty());
        (lines, elapsed.as_secs_f64() * 1e6 / lines as f64)
    }

    #[test]
    #[ignore = "a measurement, not an assertion: make bench"]
    fn what_a_line_costs() {
        // What the editor pays before it can colour anything: one dump, read.
        // The tests' own folder is made first, which sweeps the ones before it.
        crate::testing::temp_root();
        let start = std::time::Instant::now();
        let syntaxes = crate::syntax::sublime::Syntaxes::load();
        let load = start.elapsed();
        println!(
            "set:        {} definitions, loaded in {:.1} ms",
            syntaxes.count(),
            load.as_secs_f64() * 1e3
        );

        let rust = BLOCK.repeat(200);
        let (lines, each) = timed(Language::Rust, &rust);
        println!("rust:       {lines} lines, {each:.1} us/line");

        let ts = "export function greet(name: string): number {\n  const x = `a ${name} b`;\n  return x.length; // note\n}\n".repeat(400);
        let (lines, each) = timed(Language::TypeScript, &ts);
        println!("typescript: {lines} lines, {each:.1} us/line");

        // Doc comments read as Markdown, with an example in a fence: the
        // second parser's share of a documented file.
        let jsdoc = "/**\n * Resets `target` from `source`.\n *\n * ```js\n * reset(target, { q: [] })\n * ```\n *\n * @param {T} target\n */\nexport const reset = (target, source) => copy(source)\n".repeat(400);
        let (lines, each) = timed(Language::JavaScript, &jsdoc);
        println!("jsdoc:      {lines} lines, {each:.1} us/line");

        let html = "<div class=\"box\" id=\"x\">\n<p>Some text here</p>\n<script>const x = 1;</script>\n</div>\n".repeat(400);
        let (lines, each) = timed(Language::Html, &html);
        println!("html:       {lines} lines, {each:.1} us/line");

        // A keystroke in the middle of a window of the Rust file: the pass the
        // editor waits on while somebody types.
        let mut worker = Worker::new();
        let window = (1500, 1560);
        worker.ask(&rust, Language::Rust, window, 0);
        let mut text: Vec<String> = rust.split_inclusive('\n').map(String::from).collect();
        let times = 200;
        let at = (1530..).find(|&at| text[at].len() > 8).unwrap();
        let typed: Vec<String> = (0..times)
            .map(|n| {
                text[at].insert(4, if n % 2 == 0 { 'x' } else { 'y' });
                text.concat()
            })
            .collect();
        let start = std::time::Instant::now();
        for source in &typed {
            let mut dirty = Dirty::CLEAN;
            dirty.edited(at, 0, 0);
            super::tests::after_edit_in(&mut worker, Language::Rust, source, dirty, window);
        }
        let each = start.elapsed().as_secs_f64() * 1e6 / times as f64;
        println!("keystroke:  {each:.1} us for a window of {} lines", window.1 - window.0 + 2 * MARGIN);

        // The process's high-water mark: the sets the workers loaded and all
        // they compiled. Linux says it; elsewhere the line is left out.
        let peak = std::fs::read_to_string("/proc/self/status").ok().and_then(|status| {
            let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
            Some(line["VmHWM:".len()..].trim().to_owned())
        });
        if let Some(peak) = peak {
            println!("memory:     {peak} at peak");
        }
    }
}
