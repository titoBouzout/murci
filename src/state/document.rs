//! The authoritative buffer. Edits are applied synchronously on the UI thread —
//! a rope splice is sub-microsecond, and routing keystrokes through a worker
//! would only add latency.

use std::path::PathBuf;

use ropey::Rope;

use super::derived::Derived;
use super::tab::{Caret, TabId};
use crate::syntax::{HighlightMap, Language};

slotmap::new_key_type! {
    pub struct DocId;
}

/// A single splice: replace `removed` at `start` (character index) with `inserted`.
#[derive(Clone, Debug)]
pub struct Edit {
    pub start: usize,
    pub removed: String,
    pub inserted: String,
}

impl Edit {
    pub fn inverse(&self) -> Edit {
        Edit {
            start: self.start,
            removed: self.inserted.clone(),
            inserted: self.removed.clone(),
        }
    }
}

/// A group of edits undone/redone as a unit, plus the carets around them. One
/// keystroke through five carets is one transaction, so one undo puts all five
/// back — anything else and undo would walk backwards through an edit the user
/// experienced as a single action.
#[derive(Clone, Debug)]
pub struct Transaction {
    pub edits: Vec<Edit>,
    pub before: Vec<Caret>,
    pub after: Vec<Caret>,
    /// Which state of the buffer this leaves behind, so one can be named
    /// without comparing text. Minted by [`Document::mint`] and never reused,
    /// which is the whole point: the state after undoing twice and typing
    /// something else is *not* the state that was saved, even though the stack
    /// is the same height, and a counter is the only thing that can say so.
    ///
    /// Belongs to this run and is never written down — a history read back
    /// from `undo.bin` is renumbered as it is adopted.
    pub id: u64,
    /// What the edits weigh, kept beside them: it is asked for on every
    /// keystroke that records, undoes or redoes, and a transaction that has
    /// been joined into a hundred times must not be re-added every time.
    bytes: usize,
    /// The view whose carets these are: the one that made the edit.
    ///
    /// A document can be open in several views, and the carets in a
    /// transaction are one view's. Handing them to whichever view happens to
    /// press Ctrl+Z moved that view's caret to where somebody else was typing
    /// — so they are given back only to the view that recorded them, and every
    /// other view follows the text like it does for any other edit.
    ///
    /// `None` is a transaction no live view owns: one a reload recorded, which
    /// nobody typed and which carries no carets at all, and one read back from
    /// `undo.bin`, whose carets are the only surviving clue about where in the
    /// file the change was — so those are given to whoever asks.
    pub view: Option<TabId>,
}

impl Transaction {
    /// What this holds on the heap, near enough: the text it took out and the
    /// text it put in. Everything else about a transaction is a handful of
    /// integers, and the strings are what can be a megabyte.
    pub fn weight(&self) -> usize {
        self.bytes
    }

    fn weigh(edits: &[Edit]) -> usize {
        edits
            .iter()
            .map(|e| e.removed.len() + e.inserted.len())
            .sum()
    }

    /// A transaction of edits already applied. The id is minted when it is
    /// recorded — until then it is not a state the buffer has been in.
    pub fn new(
        view: Option<TabId>,
        edits: Vec<Edit>,
        before: Vec<Caret>,
        after: Vec<Caret>,
    ) -> Transaction {
        Transaction {
            bytes: Transaction::weigh(&edits),
            edits,
            before,
            after,
            id: 0,
            view,
        }
    }
}

/// Where a character index ends up after a run of edits has been applied.
///
/// The edits must be in the order they were applied, because each one's `start`
/// is in the coordinates that existed at the moment it ran — that is exactly
/// how they are recorded.
///
/// Text arriving exactly *at* the position leaves it alone rather than pushing
/// it along: a caret at the top of a file that someone else typed into stays at
/// the top of the file. A position inside text an edit removed collapses to
/// where that text began, which is the only answer that cannot end up pointing
/// into the middle of something that no longer exists.
pub fn map_position(mut pos: usize, edits: &[Edit]) -> usize {
    for edit in edits {
        let removed = edit.removed.chars().count();
        let inserted = edit.inserted.chars().count();
        if pos <= edit.start {
            continue;
        }
        if pos >= edit.start + removed {
            pos = pos + inserted - removed;
        } else {
            pos = edit.start;
        }
    }
    pos
}

/// What the same place in the text is called after the file changed under it.
///
/// A reload replaces the whole rope, so there are no edits to walk: what there
/// is instead is two texts that agree at both ends, because a file rewritten
/// while it is open has almost always changed in one place — a formatter, a
/// generator, or this editor writing a preference into its own `settings.json`
/// while the user is reading it. Measuring how far they agree from each end
/// says where everything below the change moved to.
///
/// Without this a caret is kept at its character *offset*, and a rewrite that
/// is one character shorter above it — `"word_wrap": false` becoming `true` —
/// slides every caret in the file along by one. That is the caret moving on its
/// own, which nothing the user did asked for.
///
/// Both scans are bounded by the file, which is what reading it cost in the
/// first place, and they run once for all the carets rather than once each.
pub struct Reload {
    head: usize,
    tail: usize,
    old_len: usize,
    new_len: usize,
}

impl Reload {
    pub fn new(old: &Rope, new: &Rope) -> Reload {
        let (old_len, new_len) = (old.len_chars(), new.len_chars());
        let mut head = 0;
        let mut a = old.chars();
        let mut b = new.chars();
        while head < old_len.min(new_len) {
            match (a.next(), b.next()) {
                (Some(x), Some(y)) if x == y => head += 1,
                _ => break,
            }
        }
        let mut tail = 0;
        let mut a = old.chars_at(old_len);
        let mut b = new.chars_at(new_len);
        while tail < old_len.min(new_len) - head {
            match (a.prev(), b.prev()) {
                (Some(x), Some(y)) if x == y => tail += 1,
                _ => break,
            }
        }
        Reload { head, tail, old_len, new_len }
    }

    /// Whether the file came back exactly as the buffer already had it — the
    /// two texts agree from the front all the way to the end of both. Free:
    /// the prefix scan that answers it is the one the mapping needed anyway.
    pub fn unchanged(&self) -> bool {
        self.head == self.old_len && self.old_len == self.new_len
    }

    /// The one splice that turns the old text into the new one: everything
    /// between the prefix the two share and the suffix they share.
    ///
    /// Free of the diff, because the two ends *are* the diff — the scans that
    /// found them are the scans the mapping needed anyway. It is the whole
    /// change and it is contiguous, which is what lets a reload be recorded as
    /// an edit like any other: undoing it puts back exactly the text every
    /// transaction beneath it was recorded against, so nothing below has to be
    /// remapped and nothing is left pointing at offsets that have moved.
    ///
    /// Only meaningful when the texts differ; [`Reload::unchanged`] is asked
    /// first, and answers "there is no splice here" for free.
    pub fn edit(&self, old: &Rope, new: &Rope) -> Edit {
        Edit {
            start: self.head,
            removed: old.slice(self.head..self.old_len - self.tail).to_string(),
            inserted: new.slice(self.head..self.new_len - self.tail).to_string(),
        }
    }

    /// A position above the change stays where it is, one below it moves with
    /// the text, and one *inside* what was replaced keeps its offset within
    /// what replaced it, clamped to the ends of it.
    ///
    /// The last of those is the case nothing can be known about: the old text
    /// that position pointed at is gone, and where it went is exactly what the
    /// two ends could not say. Keeping the offset is the answer that degrades
    /// well — for a file rewritten from top to bottom, where the ends agree
    /// about nothing and the whole file is "the change", it is "stay at the
    /// number you were at", which is what a reload has always done and is a
    /// great deal better than sending every caret to the end of the file.
    pub fn map(&self, pos: usize) -> usize {
        if pos <= self.head {
            return pos.min(self.new_len);
        }
        if pos >= self.old_len - self.tail {
            return self.new_len - (self.old_len - pos);
        }
        pos.clamp(self.head, self.new_len - self.tail)
    }
}

/// Ordered worst first, which is the order anything showing several of them
/// wants: `Error` sorts before `Hint` because that is how they are written.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
            Severity::Hint => "hint",
        }
    }
}

/// How a file ends its lines.
///
/// Kept as a property of the document rather than normalised away on the way in
/// and put back on the way out: the rope *is* what will be written, so a file
/// opened, looked at and saved comes back byte for byte. Normalising would mean
/// every CRLF file in a repository showing up as modified the moment it was
/// touched, which is a diff nobody asked for.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum LineEnding {
    /// `\n` — everything but Windows, and the default for a new buffer.
    #[default]
    Lf,
    /// `\r\n`.
    Crlf,
    /// `\r` alone: classic Mac, and still in the wild.
    Cr,
}

impl LineEnding {
    pub fn label(self) -> &'static str {
        match self {
            LineEnding::Lf => "LF",
            LineEnding::Crlf => "CRLF",
            LineEnding::Cr => "CR",
        }
    }

    /// Whose convention this is. `LF` and `CRLF` say nothing to anyone who has
    /// not had to care before, and the status line is exactly where somebody
    /// finds out that the file they were handed is not written the way theirs
    /// are — so the name of the system that writes it that way travels with the
    /// two letters.
    pub fn system(self) -> &'static str {
        match self {
            LineEnding::Lf => "Linux",
            LineEnding::Crlf => "Windows",
            LineEnding::Cr => "Classic Mac",
        }
    }

    /// The two together, as the status line and its menu write them.
    pub fn caption(self) -> String {
        format!("{} ({})", self.label(), self.system())
    }

    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::Crlf => "\r\n",
            LineEnding::Cr => "\r",
        }
    }

    pub const ALL: [LineEnding; 3] = [LineEnding::Lf, LineEnding::Crlf, LineEnding::Cr];

    /// What a buffer ends its lines with, from the first terminator in it.
    ///
    /// The first one, not a tally of all of them: this runs when a file is
    /// opened, and reading a whole rope to count something a single line
    /// already answers is exactly the shape of work this editor does not do. A
    /// file with mixed endings has no honest single answer anyway — what the
    /// status line then reports is what it starts with, and choosing an ending
    /// from the menu is how it gets a consistent one.
    pub fn detect(text: &Rope) -> LineEnding {
        // One line, capped: a minified file is one line, and its first
        // terminator may be a megabyte in.
        let mut chars = text.chars().take(4096);
        while let Some(c) = chars.next() {
            match c {
                '\r' => {
                    return match chars.next() {
                        Some('\n') => LineEnding::Crlf,
                        _ => LineEnding::Cr,
                    }
                }
                '\n' => return LineEnding::Lf,
                _ => {}
            }
        }
        LineEnding::Lf
    }
}

/// Does this file indent with tabs?
///
/// The first indented line answers it, and the search is capped: a file is
/// consistent about this or it is a file nobody can read anyway, and scanning
/// a whole document to find out is exactly the cost this editor does not pay.
pub fn detect_indent_tabs(text: &Rope) -> bool {
    for line in text.lines().take(200) {
        match line.chars().next() {
            Some('\t') => return true,
            Some(' ') => return false,
            _ => {}
        }
    }
    false
}

/// What kind of continuous action an edit is part of, for undo.
///
/// Undo that steps one character at a time is undo nobody uses: a sentence
/// typed and then thought better of takes forty presses to take back. So a run
/// of the same kind of keystroke collapses into one transaction — but only a
/// run that really is continuous, which is what the other two conditions in
/// [`Document::record_as`] check.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Grouping {
    /// Never joins to anything, and nothing joins to it: an indent, a paste, a
    /// line moved, a newline. Each is one action already, and the whole point
    /// of grouping is that one press should be one undo.
    Alone,
    /// Ordinary characters going in.
    Typing,
    /// Backspace.
    Deleting,
    /// Delete, which eats forwards and so cannot be the same run as backspace.
    DeletingForward,
    /// The file being rewritten under the buffer. Joins to another of itself
    /// and to nothing else, and — alone among these — without a clock: what
    /// separates two runs of typing is a pause, and nobody typed here. Two
    /// writes by a build with nothing from the user in between are one state
    /// the user never saw, so they are one step back to the text they last
    /// touched, whether the writes were a second or an hour apart.
    Reloading,
    /// A colour being dragged around the wheel. A hundred writes of the same
    /// four characters is one thing the user did, and one thing to undo — and
    /// the wheel is not the keyboard, so nothing else can arrive in the middle
    /// of the run to break it.
    Picking,
}

/// How long a run of typing may pause before the next character starts a new
/// one. Long enough to think mid-sentence, short enough that coming back to a
/// buffer and carrying on is a separate thing to undo.
const GROUP_IDLE: std::time::Duration = std::time::Duration::from_millis(1200);

/// How many steps back one document keeps, and how many are let go at a time
/// when it is full — in a batch, so that a stack at the ceiling does not move
/// every element of a vector on every keystroke.
const MAX_STEPS: usize = 4096;
const STEPS_DROPPED: usize = 1024;

/// And what they may weigh, which is the ceiling that actually binds.
///
/// A count bounds a day of typing and nothing else: four thousand
/// transactions are a few hundred kilobytes when they are keystrokes and two
/// gigabytes when they are pastes of a megabyte, and a file being rewritten
/// under an open tab records one splice the size of the file every time it is
/// written. So the history is measured, and the oldest steps go until it fits.
///
/// Eight times what one document may write to `undo.bin`: what is kept in
/// memory should be more than what survives a restart, and both are per
/// document.
const MAX_HISTORY_BYTES: usize = 8 * crate::user::undo::MAX_DOC_BYTES;

/// The lines that could have picked up trailing whitespace since the buffer
/// last agreed with the disk.
///
/// It exists so that trimming on save costs what was typed rather than what the
/// file contains: a keystroke at the bottom of a hundred-thousand-line file
/// must not turn Ctrl+S into a walk of the whole rope looking for spaces nobody
/// put there. A document read off disk starts as `All`, because the spaces
/// already in the file are nobody's edit and are exactly what the setting was
/// turned on to remove; from the first save onwards it is the handful of lines
/// that have been edited since.
///
/// Line numbers move under the edits below them, so they are shifted as those
/// edits land. That costs one pass over a small list per splice — and past
/// [`MAX_TOUCHED`] the list stops being small, so it collapses back to `All`
/// rather than growing into the thing it exists to avoid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Touched {
    /// Every line: the state a file arrives in.
    All,
    /// These lines, sorted and unique.
    Lines(Vec<usize>),
}

/// Past this many separate lines, remembering which ones costs more than
/// reading them all would.
const MAX_TOUCHED: usize = 4096;

impl Default for Touched {
    fn default() -> Self {
        Touched::All
    }
}

impl Touched {
    /// A splice starting on `line` that inserted `added` newlines and changed
    /// the line count by `delta`.
    pub fn edited(&mut self, line: usize, added: usize, delta: isize) {
        let Touched::Lines(lines) = self else { return };
        if delta != 0 {
            for at in lines.iter_mut() {
                // The line the splice starts on does not move; the ones after
                // it do, by however many lines it added or took away.
                if *at > line {
                    *at = at.saturating_add_signed(delta);
                }
            }
        }
        // The line it started on, and every line the inserted text spans: text
        // pasted over four lines can leave trailing whitespace on all four.
        lines.extend(line..=line + added);
        lines.sort_unstable();
        lines.dedup();
        if lines.len() > MAX_TOUCHED {
            *self = Touched::All;
        }
    }

    /// The buffer agrees with the disk again: nothing has been typed since.
    pub fn saved(&mut self) {
        *self = Touched::Lines(Vec::new());
    }
}

/// A run of lines washed with the colour of one severity, in a document the
/// editor composed. `to` is exclusive.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Band {
    pub from: usize,
    pub to: usize,
    pub severity: Severity,
}

/// Positions are LSP-native (line + UTF-16 code unit) and converted to character
/// columns lazily, only for the handful of diagnostics actually on screen.
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub line: usize,
    pub start_u16: usize,
    pub end_line: usize,
    pub end_u16: usize,
    pub severity: Severity,
    pub message: String,
    pub source: Option<String>,
}

/// One splice, as the language server counts: the range it replaced in the
/// text *the server had*, and what went there instead.
///
/// LSP-native positions for the same reason a [`Diagnostic`]'s are — the
/// server counts UTF-16 code units and the rope counts characters — except
/// that these are converted eagerly, because the only moment the answer exists
/// is before the splice lands.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub line: usize,
    pub start_u16: usize,
    pub end_line: usize,
    pub end_u16: usize,
    pub text: String,
}

/// Something a prose checker has to say about a run of text: a misspelling, a
/// repeated word, two spaces where one was meant.
///
/// Positions are LSP-native for the same reason a [`Diagnostic`]'s are — the
/// server counts UTF-16 code units, the rope counts characters, and converting
/// lazily means only the handful on screen are ever converted.
#[derive(Clone, Debug)]
pub struct Correction {
    pub line: usize,
    pub start_u16: usize,
    pub end_line: usize,
    pub end_u16: usize,
    /// The whole complaint, as the server phrases it.
    pub message: String,
    /// What it is called in two words, when the server offers that.
    pub short: String,
    /// What to put there instead, best first. Not always words: "remove the
    /// duplicate space" arrives as a replacement of two spaces by one.
    pub replacements: Vec<String>,
    /// The rule that fired, so "never this again" has something to name.
    pub rule: String,
    pub category: String,
    /// Whether this is a spelling mistake as opposed to a matter of grammar or
    /// style, which is the difference between the two colours it is drawn in.
    pub misspelling: bool,
    /// The text the complaint is about, kept because "ignore this word" has to
    /// name the word and the rope may have moved on by the time it is asked.
    pub text: String,
    /// What the server decided it was reading — `en-US`, `de-DE`. Worth
    /// showing, because the checker detects the language sentence by sentence
    /// and a complaint that makes no sense is usually one made in the wrong
    /// language.
    pub language: String,
}

/// Characters looked at either side of the pointer when hunting for a link.
/// A URL longer than this is not one anybody meant to click.
const MAX_LINK: usize = 512;

/// Where a link in the text goes. Two kinds, because there are two answers:
/// the desktop's browser has the web, and the editor has the disk — and a file
/// name may say which line of it was meant, which a URL never does.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Url(String),
    Path(crate::state::paths::Spec),
}

pub struct Document {
    pub path: Option<PathBuf>,
    /// What to call it when there is no file to name it after.
    pub label: Option<String>,
    pub text: Rope,
    /// Bumped on every edit. Worker replies carrying a different version are stale.
    pub version: u64,
    /// The state this buffer was in when it last agreed with its file — the
    /// id of the transaction on top of the undo stack at that moment, or `0`
    /// for "nothing had been done to it". `None` is a buffer that has never
    /// agreed with a file at all: unsaved text a session put back, which is
    /// dirty from the first frame and stays dirty until it is written.
    ///
    /// Not a version number. A version counts *changes*, so undoing back to
    /// the text on disk left the tab claiming unsaved work it did not have —
    /// and closing it asked to save a buffer identical to its file. A state
    /// can be returned to; a version cannot.
    pub saved: Option<u64>,
    /// The last id handed out. See [`Transaction::id`].
    next_id: u64,
    /// What the undo stack weighs, kept as it changes rather than measured:
    /// every keystroke would otherwise walk it. See [`MAX_HISTORY_BYTES`].
    undo_bytes: usize,
    /// The mark of the text this buffer and its file last agreed on: what was
    /// read from that path, or written to it. `None` for a buffer that has
    /// never met a file — a scratch buffer, git output, a session's unsaved
    /// text put back without reading the disk at all.
    ///
    /// It goes out with a re-read so the worker can answer "nothing changed"
    /// without waking this thread: a notification is not a change, and finding
    /// that out must not cost a rope built from a copy of what is already here.
    /// A mark of the *text*, not a timestamp — that is what makes it right
    /// across two processes and across a clock too coarse to tell two writes
    /// apart. See `workers::fs::mark`.
    pub disk: Option<u64>,
    pub language: Language,

    pub highlights: Derived<HighlightMap>,
    /// What the language server has complained about, **sorted by line** and
    /// then by column and severity — `workers::lsp::parse_diagnostics` sorts
    /// before sending, and everything here relies on it: the gutter marks are
    /// found by binary search over the lines on screen (`diagnostics_in`), and
    /// the worst on a line is the first of the ones on it.
    pub diagnostics: Derived<Vec<Diagnostic>>,
    /// What the prose checker says about the prose on screen. Windowed the way
    /// the highlights are — it is computed *from* them — so it describes the
    /// same span of lines the colours do, and is dropped the moment the text
    /// under it changes.
    pub corrections: Derived<Vec<Correction>>,
    /// The window and the version the last check went out for, so scrolling
    /// inside what has already been asked about costs nothing and a frame does
    /// not re-ask sixty times a second.
    pub prose_sent: Option<(usize, usize, u64)>,

    pub undo: Vec<Transaction>,
    pub redo: Vec<Transaction>,
    /// Whether the text has been replaced under this buffer since it was
    /// opened — a reload, or a revert. Both throw the history away on purpose,
    /// and this is what stops one being handed back.
    ///
    /// Without it, "both stacks empty" would mean two different things: a tab
    /// that has not been touched since it opened, and one whose history was
    /// deliberately dropped a moment ago. Only the first may be given the
    /// history kept for that file in `user::undo` — a reverted buffer is the
    /// user saying there is nothing to go back to, and a reloaded one is not
    /// the text anything recorded before it describes. Never unset: the text
    /// it was opened holding is not coming back.
    pub replaced: bool,

    /// Lowest line edited since the last highlight request. The colourer
    /// resumes from a saved parse state at or before it, so this is how an
    /// edit at the bottom of a long file costs the bottom of a long file.
    pub dirty_from: usize,
    /// Window of lines the colourer was last asked for, so a scroll that stays
    /// inside it costs nothing.
    pub highlight_window: (usize, usize),
    /// What the colourer says it is actually using — the name of the Sublime
    /// syntax. Reported rather than assumed, so the status bar cannot claim a
    /// language the colours disagree with.
    pub syntax: Option<std::sync::Arc<str>>,
    /// A syntax somebody named for *this* document, from the status bar. It
    /// beats the extension, the pin on the extension and the first line — it is
    /// the most specific thing anyone has said about this file — and `None` is
    /// the ordinary case of nobody having said anything.
    pub syntax_choice: Option<std::sync::Arc<str>>,
    /// Registered with the language server.
    pub lsp_open: bool,
    /// Which server it was registered *with*: the project root it was found
    /// under when it was announced. Servers are one per language per root — two
    /// windows on two projects are two servers — and a document keeps talking
    /// to the one it was opened on, so that a `didChange` can never land on a
    /// server that never heard of the file. `None` is a file under no root at
    /// all, which is a server of its own.
    pub lsp_root: Option<std::path::PathBuf>,
    /// Edited since the last `didChange` was sent.
    pub lsp_dirty: bool,
    /// The splices the server has not been told about yet, in the coordinates
    /// it had when each of them happened — which is why they are recorded here
    /// rather than worked out later: after the rope has moved on, where a
    /// splice *was* is not a question the text can answer any more.
    ///
    /// Sending these instead of the whole file is the difference between a
    /// keystroke costing the length of what was typed and costing the length
    /// of the document, at both ends of the pipe: a server told the whole of a
    /// 3MB file every time somebody pauses re-parses 3MB every time somebody
    /// pauses.
    pub lsp_changes: Vec<Change>,
    /// The version the server has. With `lsp_changes` it is what says whether
    /// the two agree: every splice bumps `version` by one and records one
    /// change, so `lsp_synced + lsp_changes.len() == version` unless something
    /// replaced the rope wholesale — a reload, a buffer restored — and then
    /// the next message is the whole file rather than a lie about it.
    ///
    /// Derived from the numbers rather than a flag anybody has to remember to
    /// set: a new way to replace the text cannot forget to say so.
    pub lsp_synced: u64,

    /// Line runs with a grammar of their own — empty for a file, which is one
    /// language throughout, and for a hover, which is markdown throughout. The
    /// install offer is not: its prose is markdown and the command it would run
    /// is shell.
    pub segments: Vec<crate::syntax::Segment>,
    /// Runs drawn heavier than the rest — a hover's `**bold**`, once the
    /// markers are gone. Sorted by line, and empty for a file.
    pub emphasis: Vec<crate::syntax::Emphasis>,
    /// Runs that mean a URL the text does not spell — a hover's
    /// `[the docs](https://…)`, once the target is gone. Sorted by line, and
    /// empty for a file, where a link is whatever the text plainly says.
    pub links: Vec<crate::syntax::Link>,
    /// Lines that are a horizontal rule: empty in the text, and drawn as a line
    /// across the view. A hover's `---` separates the complaint from the answer
    /// and the signature from the prose, so it is drawn as a separator rather
    /// than left as three hyphens. Sorted, and empty for a file.
    pub rules: Vec<usize>,
    /// Line runs drawn over a wash of the severity's own colour. What a
    /// complaint at the top of a hover is: an error and a hint are two
    /// different pieces of news, and telling them apart should not require
    /// reading the word at the front of the sentence. Sorted by first line,
    /// disjoint, and empty for a file — a document read off disk has no
    /// severity, only the squiggles the server put in it.
    pub bands: Vec<Band>,
    /// Lines that could have picked up trailing whitespace since this buffer
    /// last matched the disk. What `trim_trailing_whitespace_on_save` reads, so
    /// that saving costs what was typed rather than what the file holds.
    pub touched: Touched,
    /// What this file ends its lines with — detected when it is read, changed
    /// from the status bar, and what a newline typed into it inserts.
    pub line_ending: LineEnding,
    /// Whether this file indents with tabs. A property of the file, like its
    /// terminators: detected when it is read, so a file written with tabs goes
    /// on being written with tabs whatever the editor's own preference is.
    pub indent_tabs: bool,
    /// The run of keystrokes the last edit belonged to, and when it landed. An
    /// edit of the same kind, from where the last one left the carets, soon
    /// enough after it, joins that transaction instead of starting another.
    open_group: Option<(Grouping, std::time::Instant)>,
    /// Text we composed rather than read: there is nothing behind it to write
    /// back to, so editing it would only lose it.
    pub read_only: bool,
    /// The branch of the repository this file lives in, as the status line
    /// reports it. `None` until the answer lands, and for a file under no
    /// repository at all — which is most files.
    ///
    /// Held here rather than in a cache keyed by folder because it belongs to
    /// the document exactly as the language does: the document moves, and the
    /// answer moves with it or is asked for again. Nothing walks a repository
    /// to fill it in.
    pub git_branch: Option<String>,
    /// The git run that filled this buffer, for the buffers that are output
    /// rather than a file: a `status`, a `diff`, a `log`.
    ///
    /// It is what makes re-running it a keystroke — reload on one of these
    /// asks git again instead of reading a file that does not exist — and what
    /// makes the answer land back in the tab that is already showing it rather
    /// than in a third one beside it. Only operations that *read* ever get
    /// here, so what a reload can repeat is never a commit.
    ///
    /// Boxed: one buffer in a session has one, and every other document should
    /// not carry the plan's width around.
    pub git: Option<Box<crate::git::Run>>,
    /// The commit this buffer is the message for.
    ///
    /// A commit message is a subject, a blank line and prose, so it is written
    /// in a buffer like any other text — and saving it is the commit, there
    /// being no file under it to write. Closing the tab abandons it, which is
    /// why nothing about it is kept anywhere else.
    pub commit: Option<Box<crate::git::Pending>>,
}

impl Document {
    pub fn new(path: Option<PathBuf>, text: Rope) -> Self {
        let line_ending = LineEnding::detect(&text);
        let indent_tabs = detect_indent_tabs(&text);
        let language = path
            .as_deref()
            .map(Language::from_path)
            .unwrap_or(Language::PlainText);
        Document {
            path,
            label: None,
            text,
            version: 1,
            saved: Some(0),
            next_id: 0,
            undo_bytes: 0,
            // Whoever built this rope says what it and the file agree on: a
            // read knows, and a buffer made out of thin air has nothing to say.
            disk: None,
            language,
            highlights: Derived::default(),
            diagnostics: Derived::default(),
            corrections: Derived::default(),
            prose_sent: None,
            undo: Vec::new(),
            redo: Vec::new(),
            replaced: false,
            dirty_from: 0,
            highlight_window: (0, 0),
            syntax: None,
            syntax_choice: None,
            lsp_open: false,
            lsp_root: None,
            lsp_dirty: false,
            lsp_changes: Vec::new(),
            lsp_synced: 0,
            segments: Vec::new(),
            emphasis: Vec::new(),
            links: Vec::new(),
            rules: Vec::new(),
            bands: Vec::new(),
            touched: Touched::All,
            line_ending,
            indent_tabs,
            open_group: None,
            read_only: false,
            git_branch: None,
            git: None,
            commit: None,
        }
    }

    /// A document built out of something a server said, rather than read from
    /// disk: no file, and read-only. Everything else about it is an ordinary
    /// document, which is the point — it highlights, scrolls and selects
    /// through exactly the same code.
    pub fn composed(
        title: String,
        text: Rope,
        language: Language,
        segments: Vec<crate::syntax::Segment>,
    ) -> Self {
        Document {
            language,
            segments,
            read_only: true,
            label: Some(title),
            ..Document::new(None, text)
        }
    }

    pub fn is_dirty(&self) -> bool {
        // A buffer with no path and nothing in it has nothing to lose: there is
        // no file it is out of step with, and no text that would be written to
        // one. Typing into it and deleting it again puts it back to that, and
        // the tab should stop claiming otherwise — the marker is a promise that
        // closing this tab throws work away, and here it would throw away
        // nothing. It also means such a tab closes without a question.
        if self.path.is_none() && self.text.len_chars() == 0 {
            return false;
        }
        self.saved != Some(self.state())
    }

    /// Which state the buffer is in: the id of the transaction on top of the
    /// undo stack, or `0` when nothing has been done to it.
    pub fn state(&self) -> u64 {
        self.undo.last().map(|tx| tx.id).unwrap_or(0)
    }

    /// This is what the file holds now. Said after a save lands, after a
    /// reload, and anywhere else the two are known to agree.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.state());
    }

    /// A state nobody has named yet.
    pub fn mint(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    /// Take on a history that was kept for this file — from `undo.bin`, or
    /// from a tab of this file that was closed earlier in this run.
    ///
    /// The states in it were named by the run that made them, and this run has
    /// its own names, so they are renumbered as they arrive: one pass over a
    /// stack that is already bounded by what may be stored. Two histories from
    /// two runs could otherwise agree about an id and disagree about what text
    /// it means.
    ///
    /// A buffer that agreed with its file before this still does — the text
    /// has not moved, only the way back through it — so the state it is in now
    /// is the saved one. A buffer that did *not*, unsaved text a session put
    /// back, cannot say which state down the stack matched the file, and stays
    /// dirty until it is written.
    pub fn adopt(&mut self, undo: Vec<Transaction>, redo: Vec<Transaction>) {
        let clean = !self.is_dirty();
        self.undo = undo;
        self.redo = redo;
        self.undo_bytes = self.undo.iter().map(Transaction::weight).sum();
        let mut id = self.next_id;
        for tx in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            id += 1;
            tx.id = id;
        }
        self.next_id = id;
        if clean {
            self.mark_saved();
        }
    }

    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .or_else(|| self.label.clone())
            .unwrap_or_else(|| "untitled".to_string())
    }

    pub fn len_chars(&self) -> usize {
        self.text.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.text.len_lines()
    }

    /// Convert an LSP (line, UTF-16 column) back to a character index, clamped.
    pub fn char_of_lsp(&self, line: usize, u16_col: usize) -> usize {
        let line = line.min(self.text.len_lines().saturating_sub(1));
        let line_start = self.text.line_to_char(line);
        let line_end = line_start + self.text.line(line).len_chars();
        let target = self.text.char_to_utf16_cu(line_start) + u16_col;
        let clamped = target.min(self.text.len_utf16_cu());
        self.text.utf16_cu_to_char(clamped).clamp(line_start, line_end)
    }

    /// What the server has to say about the character at `at`, worst first.
    ///
    /// Bounded by the problems in *this* file rather than by anything on
    /// screen, which is only acceptable because it is asked once per hover
    /// reply — never per frame, and never per row.
    pub fn diagnostics_at(&self, at: usize) -> Vec<&Diagnostic> {
        let Some(items) = self.diagnostics.get() else {
            return Vec::new();
        };
        let mut hit: Vec<&Diagnostic> = items
            .iter()
            .filter(|d| {
                let start = self.char_of_lsp(d.line, d.start_u16);
                // A zero-width range still marks the character it points at,
                // or nothing would ever be under it.
                let end = self.char_of_lsp(d.end_line, d.end_u16).max(start + 1);
                at >= start && at < end
            })
            .collect();
        hit.sort_by_key(|d| d.severity);
        hit
    }

    /// The diagnostics that start on a line in `lines`, as a contiguous slice.
    ///
    /// This is how the gutter asks: they are sorted by line, so the ones on
    /// screen are found by two binary searches and the marks cost the problems
    /// *visible*, never the problems in the file.
    pub fn diagnostics_in(&self, lines: std::ops::Range<usize>) -> &[Diagnostic] {
        let Some(items) = self.diagnostics.get() else {
            return &[];
        };
        let first = items.partition_point(|d| d.line < lines.start);
        let last = items.partition_point(|d| d.line < lines.end);
        &items[first..last]
    }

    /// The problem to go to from `at`: the next one along, or the previous one
    /// when `back`, wrapping round the file so a cycle keeps cycling. `want`
    /// narrows it to one severity — what the two counts on the status line are
    /// each about — and `None` takes them all.
    ///
    /// Bounded by the problems in this file, which is the same bound
    /// `diagnostics_at` accepts and for the same reason: it is asked once per
    /// press, never per row and never per frame.
    pub fn next_diagnostic(
        &self,
        at: usize,
        want: Option<Severity>,
        back: bool,
    ) -> Option<&Diagnostic> {
        let items = self.diagnostics.get()?;
        let mine = || {
            items
                .iter()
                .filter(|d| want.is_none_or(|s| d.severity == s))
                .map(|d| (self.char_of_lsp(d.line, d.start_u16), d))
        };
        // Strictly past where the caret is, so pressing again moves on rather
        // than landing on the same complaint for ever. Nothing past it means
        // the end of the file was reached, and the answer starts over.
        match back {
            false => mine()
                .filter(|(start, _)| *start > at)
                .min_by_key(|(start, _)| *start)
                .or_else(|| mine().min_by_key(|(start, _)| *start)),
            true => mine()
                .filter(|(start, _)| *start < at)
                .max_by_key(|(start, _)| *start)
                .or_else(|| mine().max_by_key(|(start, _)| *start)),
        }
        .map(|(_, d)| d)
    }

    /// What the prose checker says about the character at `at`, or nothing.
    ///
    /// Bounded by the corrections in the window on screen — never by the
    /// document — and asked once per right-click, never per row.
    pub fn correction_at(&self, at: usize) -> Option<&Correction> {
        self.corrections.get()?.iter().find(|c| {
            let (start, end) = self.correction_range(c);
            at >= start && at < end
        })
    }

    /// A correction's range in characters, with a zero-width one still
    /// covering the character it points at.
    pub fn correction_range(&self, correction: &Correction) -> (usize, usize) {
        let start = self.char_of_lsp(correction.line, correction.start_u16);
        let end = self
            .char_of_lsp(correction.end_line, correction.end_u16)
            .max(start + 1);
        (start, end.min(self.len_chars().max(start)))
    }

    /// Inverse of [`Document::char_of_lsp`]: what a server calls a position.
    pub fn lsp_position(&self, char_idx: usize) -> (usize, usize) {
        let idx = char_idx.min(self.len_chars());
        let line = self.text.char_to_line(idx);
        let line_start = self.text.line_to_char(line);
        (
            line,
            self.text.char_to_utf16_cu(idx) - self.text.char_to_utf16_cu(line_start),
        )
    }

    /// Which line a character index is on, clamped. `O(log n)` in the rope,
    /// never a scan.
    pub fn line_of(&self, char_idx: usize) -> usize {
        self.text.char_to_line(char_idx.min(self.len_chars()))
    }

    /// Character range of a line, excluding its trailing newline.
    pub fn line_range(&self, line: usize) -> (usize, usize) {
        if line >= self.text.len_lines() {
            let e = self.text.len_chars();
            return (e, e);
        }
        let start = self.text.line_to_char(line);
        let slice = self.text.line(line);
        let mut end = start + slice.len_chars();
        // Trim the line terminator.
        let mut chars = slice.chars_at(slice.len_chars());
        if let Some('\n') = chars.prev() {
            end -= 1;
            if let Some('\r') = chars.prev() {
                end -= 1;
            }
        }
        (start, end)
    }

    /// The emphasised runs on one line, as a contiguous slice: they are sorted
    /// by line, so a row finds its own by binary search rather than by walking
    /// what the whole document emphasises.
    pub fn emphasis_on(&self, line: usize) -> &[crate::syntax::Emphasis] {
        let lo = self.emphasis.partition_point(|e| e.line < line);
        let hi = self.emphasis[lo..].partition_point(|e| e.line == line);
        &self.emphasis[lo..lo + hi]
    }

    /// The link a character sits in: where it starts, where it ends, and where
    /// it goes — a URL for the browser, or a file name for the editor.
    ///
    /// Bounded by [`MAX_LINK`] characters either way and stopped by the line
    /// ends, so asking about a character costs the same in a one-line 10MB
    /// file as anywhere else — it is asked every frame the modifier is held.
    ///
    /// A URL is a link because of how it is spelled, and nothing has to be
    /// asked to know it. A file name is only a link if there is a file: this
    /// says where one was *named*, and whether anything is there is the
    /// filesystem's answer, off this thread ([`crate::state::LinkProbe`]).
    pub fn link_at(&self, at: usize) -> Option<(usize, usize, LinkTarget)> {
        if let Some((start, end, url)) = self.url_at(at) {
            // A `file:` URI is a file on this disk however it was spelled, and
            // the editor is what opens those. A hover answer writes its links
            // that way — the `searchValue` in `"".replace` is one — and
            // handing it to the desktop opened the user's browser on a `.d.ts`.
            return Some(match crate::state::paths::file_uri(&url) {
                Some(spec) => (start, end, LinkTarget::Path(spec)),
                None => (start, end, LinkTarget::Url(url)),
            });
        }
        self.path_at(at)
    }

    /// The colour written at a character, in document offsets: where the value
    /// starts, where it ends, and what it says.
    ///
    /// Out of the highlight map, which is where the colours are — found by the
    /// colourer while it was already walking the line, for the window on
    /// screen. So this answers for a character that is visible and says
    /// nothing about one that is not, which is exactly right for the two
    /// questions it is asked: what the pointer is on, and what was clicked.
    ///
    /// `fresh` is for the second of those. Painting a swatch out of a map that
    /// is a frame behind the rope is the staleness the derived layer is *for*;
    /// writing a value back over a range that map named is not — the columns
    /// would be the ones the text had before the last keystroke.
    pub fn color_at(&self, at: usize, fresh: bool) -> Option<(usize, usize, crate::syntax::color::Value)> {
        if fresh && self.highlights.is_stale(self.version) {
            return None;
        }
        let map = self.highlights.get()?;
        let at = at.min(self.len_chars());
        let line = self.text.char_to_line(at);
        let start = self.text.line_to_char(line);
        map.colors_on(line)
            .iter()
            .map(|c| (start + c.start as usize, start + c.end as usize, c.value))
            .find(|(from, to, _)| at >= *from && at < *to)
    }

    /// A file name under a character, with the place inside it the text named:
    /// `src/main.rs:42:5` in a compiler's complaint, `./util.js` in an import,
    /// a name in quotes. One window of the line either side of the character,
    /// so it costs the same in any file.
    fn path_at(&self, at: usize) -> Option<(usize, usize, LinkTarget)> {
        let at = at.min(self.len_chars());
        let line = self.text.char_to_line(at);
        let (line_start, line_end) = self.line_range(line);
        let at = at.clamp(line_start, line_end);
        let floor = line_start.max(at.saturating_sub(MAX_LINK));
        let ceiling = line_end.min(at + MAX_LINK);
        let window: String = self.text.slice(floor..ceiling).to_string();
        let (from, to, spec) = crate::state::paths::span_at(&window, at - floor)?;
        // Every word in a file is a run of characters a name could be made of,
        // and asking the disk about each one the pointer crosses is a stat per
        // word. A name has to look like one first: a separator in it, a home
        // directory, a suffix, or a line number after it — which is every
        // shape a path is actually written in.
        let named = spec.text.contains('/')
            || spec.text.contains('\\')
            || spec.text.starts_with('~')
            || spec.line.is_some()
            || matches!(spec.text.rsplit_once('.'), Some((head, ext))
                if !head.is_empty()
                    && (1..=8).contains(&ext.chars().count())
                    && ext.chars().all(|c| c.is_ascii_alphanumeric()));
        named.then(|| (floor + from, floor + to, LinkTarget::Path(spec)))
    }

    /// The URL a character sits in, by how it is spelled: a scheme, or the
    /// `www.` everybody means a link by.
    fn url_at(&self, at: usize) -> Option<(usize, usize, String)> {
        let line = self.text.char_to_line(at.min(self.len_chars()));
        let (line_start, line_end) = self.line_range(line);
        let at = at.clamp(line_start, line_end);
        // A run that carries a URL the text does not say wins: those words are
        // the whole of what the reader can see of the link, so a scan of the
        // text they were left in would find something else or nothing at all.
        for link in self.recorded_links_on(line) {
            let (start, end) = (line_start + link.start as usize, line_start + link.end as usize);
            if at >= start && at < end.min(line_end) {
                return Some((start, end.min(line_end), link.url.clone()));
            }
        }
        let is_url = |c: char| {
            !c.is_whitespace() && !c.is_control() && !"()<>\"'`{}|\\^[]".contains(c)
        };
        let mut start = at;
        let floor = line_start.max(at.saturating_sub(MAX_LINK));
        let mut back = self.text.chars_at(at);
        while start > floor {
            match back.prev() {
                Some(c) if is_url(c) => start -= 1,
                _ => break,
            }
        }
        let ceiling = line_end.min(at + MAX_LINK);
        let mut end = at;
        let mut forward = self.text.chars_at(at);
        while end < ceiling {
            match forward.next() {
                Some(c) if is_url(c) => end += 1,
                _ => break,
            }
        }
        if end <= start {
            return None;
        }
        let run: String = self.text.slice(start..end).to_string();

        // A URL is what follows a scheme, so the run is cut back to where the
        // scheme begins: `see(https://x` is a link to `https://x`, not to the
        // whole run.
        let (offset, url) = match run.find("://") {
            Some(colon) => {
                let scheme: String = run[..colon]
                    .chars()
                    .rev()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '+' || *c == '-' || *c == '.')
                    .collect();
                if scheme.is_empty() {
                    return None;
                }
                let begin = colon - scheme.len();
                (begin, run[begin..].to_string())
            }
            // `www.example.com` is what everybody means by a link, written
            // without the part nobody types any more.
            None => match run.find("www.") {
                Some(begin) => (begin, format!("https://{}", &run[begin..])),
                None => return None,
            },
        };

        // Prose puts punctuation after a link; the link does not include it.
        let trimmed = url.trim_end_matches(|c| ".,;:!?'\"".contains(c));
        let cut = url.chars().count() - trimmed.chars().count();
        let start = start + run[..offset].chars().count();
        let end = end - cut;
        if end <= start || at < start || at >= end {
            return None;
        }
        Some((start, end, trimmed.to_string()))
    }

    /// Every link on one line, as absolute character ranges.
    ///
    /// For the documents that are read rather than edited — a hover reply, a
    /// list of locations — where a URL is live without a modifier and so has to
    /// say so before the click: it is underlined wherever it is, not only under
    /// the pointer. Bounded by the line, and only ever asked about the lines on
    /// screen; a composed document is capped at [`markdown::MAX_COLS`] columns
    /// anyway.
    ///
    /// [`markdown::MAX_COLS`]: crate::syntax::markdown::MAX_COLS
    pub fn links_on(&self, line: usize) -> Vec<(usize, usize, String)> {
        let (start, end) = self.line_range(line);
        let chars: Vec<char> = self.text.slice(start..end).chars().collect();
        let mut out: Vec<(usize, usize, String)> = self
            .recorded_links_on(line)
            .iter()
            .map(|l| {
                (
                    start + l.start as usize,
                    (start + l.end as usize).min(end),
                    l.url.clone(),
                )
            })
            .filter(|(s, e, _)| e > s)
            .collect();
        let mut at = 0;
        while at < chars.len() {
            // Only the two shapes `link_at` recognises are worth asking about,
            // so a line of prose costs a scan and no more.
            let anchored = chars[at..].starts_with(&[':', '/', '/'])
                || chars[at..].starts_with(&['w', 'w', 'w', '.']);
            if anchored {
                if let Some(link) = self.url_at(start + at) {
                    at = link.1 - start;
                    // A recorded run whose words happen to *be* the URL is the
                    // same link found twice, not two of them.
                    if !out.iter().any(|(s, e, _)| link.0 < *e && *s < link.1) {
                        out.push(link);
                    }
                    continue;
                }
            }
            at += 1;
        }
        out.sort_by_key(|(s, _, _)| *s);
        out
    }

    /// The runs on one line that carry a URL of their own, as a contiguous
    /// slice: they are sorted by line, so a row's are found by binary search
    /// rather than by a walk of the whole document's.
    fn recorded_links_on(&self, line: usize) -> &[crate::syntax::Link] {
        let lo = self.links.partition_point(|l| l.line < line);
        let hi = self.links[lo..].partition_point(|l| l.line == line);
        &self.links[lo..lo + hi]
    }

    /// Apply one splice, and remember the line it starts on.
    ///
    /// That line is all the colourer needs: a `.sublime-syntax` reads a line
    /// out of the state the line before it left, so nothing above the splice
    /// can have changed meaning, however much was inserted below it.
    pub fn apply_edit(&mut self, edit: &Edit) {
        let start = edit.start.min(self.text.len_chars());
        let removed_chars = edit.removed.chars().count();
        let old_end = (start + removed_chars).min(self.text.len_chars());

        let line = self.text.char_to_line(start);

        // Where this splice is, said in the coordinates the server has, while
        // the text it is about is still here to be asked. Only for a file the
        // server has been told about: a scratch buffer recording changes
        // nobody will ever be sent is a growing list for nothing.
        if self.lsp_open {
            let (start_line, start_u16) = self.lsp_position(start);
            let (end_line, end_u16) = self.lsp_position(old_end);
            self.lsp_changes.push(Change {
                line: start_line,
                start_u16,
                end_line,
                end_u16,
                text: edit.inserted.clone(),
            });
        }

        if old_end > start {
            self.text.remove(start..old_end);
        }
        if !edit.inserted.is_empty() {
            self.text.insert(start, &edit.inserted);
        }

        self.version += 1;
        self.lsp_dirty = true;
        self.dirty_from = self.dirty_from.min(line);
        let was = edit.removed.matches('\n').count();
        let now = edit.inserted.matches('\n').count();
        self.touched.edited(line, now, now as isize - was as isize);
    }

    /// Record a transaction whose edits were already applied. A multi-caret
    /// edit has to apply each caret's splice before the next caret's offsets
    /// can be read, so it applies as it goes and records at the end.
    pub fn record(&mut self, tx: Transaction) {
        self.record_as(tx, Grouping::Alone);
    }

    /// The same, saying what kind of run this edit belongs to.
    ///
    /// It joins the transaction already at the top of the history when all
    /// three of these hold, and starts a new one otherwise:
    ///
    /// - it is the same kind of run, and a kind that groups at all;
    /// - the carets it started from are exactly the carets the last one left
    ///   behind, so nothing was clicked, moved or selected in between — this is
    ///   also what keeps a group from spanning two different places in the file;
    /// - it arrived within [`GROUP_IDLE`] of the last one.
    ///
    /// The result is that a word typed is one undo, a word typed after a pause
    /// is two, and typing here and then over there is two wherever the pause
    /// fell.
    pub fn record_as(&mut self, mut tx: Transaction, group: Grouping) {
        let now = std::time::Instant::now();
        tx.id = self.mint();
        let joins = group != Grouping::Alone
            && self.open_group.is_some_and(|(kind, at)| {
                kind == group
                    && (group == Grouping::Reloading || now.duration_since(at) < GROUP_IDLE)
            })
            && self.undo.last().is_some_and(|last| {
                // A run that has already reached the ceiling stops taking
                // more. Joining is what makes one action out of many, and
                // [`trim`] never drops the newest step — so a run that goes on
                // for ever is a step that grows for ever and can never be let
                // go of. Ending it here leaves an ordinary step behind, which
                // the ceiling can then drop like any other.
                last.bytes <= MAX_HISTORY_BYTES && last.after == tx.before
            });
        self.open_group = Some((group, now));
        self.redo.clear();
        if joins {
            let id = tx.id;
            let added = tx.weight();
            let last = self.undo.last_mut().expect("checked by `joins`");
            last.edits.extend(tx.edits);
            last.after = tx.after;
            last.bytes += added;
            self.undo_bytes += added;
            // A joined transaction leaves the buffer somewhere it has not been
            // before, so it is a new state even though the stack is the same
            // height. Without this, typing a second character into a run that
            // was saved after the first would read as saved.
            last.id = id;
            self.trim();
            return;
        }
        self.undo_bytes += tx.weight();
        self.undo.push(tx);
        self.trim();
    }

    /// Let go of the oldest steps until the history fits — in steps and in
    /// bytes. An editor left open for days must not grow for ever.
    ///
    /// The newest step is never dropped, even when it is over the ceiling on
    /// its own. A ceiling that leaves the user unable to take back the paste
    /// that hit it takes away the one step they are most likely to want.
    ///
    /// Only the undo stack is measured. The redo stack cannot grow on its own
    /// — it fills only with steps taken off this one, and recording anything
    /// empties it.
    fn trim(&mut self) {
        let mut drop = 0;
        if self.undo.len() > MAX_STEPS {
            drop = STEPS_DROPPED;
        }
        let mut bytes = self.undo_bytes;
        for tx in &self.undo[..drop] {
            bytes -= tx.weight();
        }
        while bytes > MAX_HISTORY_BYTES && drop + 1 < self.undo.len() {
            bytes -= self.undo[drop].weight();
            drop += 1;
        }
        if drop == 0 {
            return;
        }
        // A state that has just been let go of cannot be returned to, so a
        // buffer saved in it is modified for ever after — including the state
        // it was opened in, which is `0` and is what an empty stack reads as.
        // Without this, undoing everything that is left would put the buffer
        // at the bottom of a stack that no longer reaches the file and call it
        // saved.
        let lost = self.saved == Some(0)
            || self.undo[..drop].iter().any(|tx| Some(tx.id) == self.saved);
        if lost {
            self.saved = None;
        }
        self.undo.drain(0..drop);
        self.undo_bytes = bytes;
    }

    /// Throw the history away: it describes text this buffer no longer holds.
    pub fn forget_history(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.undo_bytes = 0;
    }

    /// Returns the view the carets belong to, those carets, and the edits
    /// that were applied in the order they ran — every other view onto this
    /// document maps its own carets through them.
    pub fn undo(&mut self) -> Option<(Option<TabId>, Vec<Caret>, Vec<Edit>)> {
        // Undoing ends the run being typed: the next character starts a
        // transaction of its own rather than joining the one just taken back.
        self.open_group = None;
        let tx = self.undo.pop()?;
        self.undo_bytes -= tx.weight();
        // Undoing runs the inverses backwards: the last edit applied is the
        // first one taken back, or the offsets underneath it have moved.
        let undone: Vec<Edit> = tx.edits.iter().rev().map(|e| e.inverse()).collect();
        for edit in &undone {
            self.apply_edit(edit);
        }
        let carets = tx.before.clone();
        let view = tx.view;
        self.redo.push(tx);
        Some((view, carets, undone))
    }

    pub fn redo(&mut self) -> Option<(Option<TabId>, Vec<Caret>, Vec<Edit>)> {
        self.open_group = None;
        let tx = self.redo.pop()?;
        for edit in &tx.edits {
            self.apply_edit(edit);
        }
        let carets = tx.after.clone();
        let edits = tx.edits.clone();
        let view = tx.view;
        self.undo_bytes += tx.weight();
        self.undo.push(tx);
        Some((view, carets, edits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str) -> Document {
        Document::new(None, Rope::from_str(text))
    }

    /// A history is bounded by what it weighs, not only by how many steps it
    /// is. Four thousand keystrokes are a few hundred kilobytes; four thousand
    /// pastes of a megabyte are four gigabytes, and a file rewritten under an
    /// open tab records a splice the size of the file every time it is
    /// written.
    #[test]
    fn a_history_is_bounded_by_what_it_weighs() {
        let mut d = doc("");
        let big = "x".repeat(MAX_HISTORY_BYTES / 8);
        for n in 0..40 {
            let at = d.text.len_chars();
            let edit = Edit { start: at, removed: String::new(), inserted: big.clone() };
            d.apply_edit(&edit);
            d.record(Transaction::new(None, vec![edit], Vec::new(), Vec::new()));
            assert!(
                d.undo_bytes <= MAX_HISTORY_BYTES,
                "step {n}: {} bytes of history",
                d.undo_bytes
            );
        }
        assert!(!d.undo.is_empty(), "and there is still a history");
        assert_eq!(
            d.undo_bytes,
            d.undo.iter().map(Transaction::weight).sum::<usize>(),
            "the running total is what the stack actually holds"
        );

        // Walking back and forth moves the weight between the stacks and
        // leaves the count of what is behind the caret right.
        d.undo();
        assert_eq!(d.undo_bytes, d.undo.iter().map(Transaction::weight).sum::<usize>());
        d.redo();
        assert_eq!(d.undo_bytes, d.undo.iter().map(Transaction::weight).sum::<usize>());
    }

    /// A run that never ends is a step that never stops growing. Joining
    /// makes one action out of many, and the newest step is never dropped —
    /// so without an end to the run, a file rewritten under an idle buffer all
    /// afternoon becomes one transaction the ceiling cannot touch.
    #[test]
    fn a_run_that_reaches_the_ceiling_stops_taking_more() {
        let mut d = doc("");
        let big = "x".repeat(MAX_HISTORY_BYTES / 4);
        for n in 0..12 {
            let at = d.text.len_chars();
            let edit = Edit { start: at, removed: String::new(), inserted: big.clone() };
            d.apply_edit(&edit);
            d.record_as(
                Transaction::new(None, vec![edit], Vec::new(), Vec::new()),
                Grouping::Reloading,
            );
            assert!(
                d.undo_bytes <= 2 * MAX_HISTORY_BYTES,
                "write {n}: {} bytes of history",
                d.undo_bytes
            );
        }
        // The run ended and started again rather than growing without end, so
        // what is on the stack is a step the ceiling can let go of — which is
        // what it then did, twelve writes of a quarter of it leaving one
        // ordinary step behind rather than one that is three times the
        // ceiling and undroppable.
        assert!(!d.undo.is_empty());
        assert!(d.undo_bytes <= 2 * MAX_HISTORY_BYTES);
        assert_eq!(
            d.undo_bytes,
            d.undo.iter().map(Transaction::weight).sum::<usize>(),
            "the running total is what the stack actually holds"
        );
        // And what is left is still a history: the last writes come back off
        // in one step, as a run.
        let before = d.text.len_chars();
        d.undo();
        assert!(d.text.len_chars() < before);
    }

    /// One step is never dropped for being too heavy. A ceiling that leaves
    /// the user unable to take back the paste that hit it takes away the one
    /// step they are most likely to want.
    #[test]
    fn the_newest_step_survives_a_ceiling_it_broke_on_its_own() {
        let mut d = doc("");
        let huge = "x".repeat(MAX_HISTORY_BYTES * 2);
        let edit = Edit { start: 0, removed: String::new(), inserted: huge };
        d.apply_edit(&edit);
        d.record(Transaction::new(None, vec![edit], Vec::new(), Vec::new()));
        assert_eq!(d.undo.len(), 1, "the step that broke the ceiling is kept");
        assert!(d.undo().is_some(), "and can be taken back");
        assert_eq!(d.text.len_chars(), 0);
    }

    /// A state that has been let go of cannot be returned to, and a buffer
    /// saved in it is modified for ever after. The state a file was opened in
    /// is `0`, which is also what an empty stack reads as — so without this,
    /// undoing everything left after a trim would put the buffer at the bottom
    /// of a stack that no longer reaches the file and call it saved.
    #[test]
    fn a_saved_state_that_was_dropped_stops_being_the_saved_one() {
        let mut d = doc("");
        assert!(!d.is_dirty(), "as opened");
        let big = "x".repeat(MAX_HISTORY_BYTES / 4);
        for _ in 0..8 {
            let at = d.text.len_chars();
            let edit = Edit { start: at, removed: String::new(), inserted: big.clone() };
            d.apply_edit(&edit);
            d.record(Transaction::new(None, vec![edit], Vec::new(), Vec::new()));
        }
        assert!(d.undo.len() < 8, "the oldest steps went");
        while d.undo().is_some() {}
        assert!(d.undo.is_empty());
        assert!(
            d.is_dirty(),
            "the bottom of what is left is not the text the file holds"
        );
    }

    /// A splice records where it was in the coordinates the server has —
    /// before it lands, because afterwards the text cannot say where it was —
    /// and counts UTF-16 units, which is what the protocol counts.
    #[test]
    fn a_splice_is_recorded_where_the_server_thinks_it_is() {
        let mut d = doc("let a = 1\nlet b = 2\n");
        // Nothing is recorded for a buffer no server has been told about.
        d.apply_edit(&Edit { start: 4, removed: String::new(), inserted: "x".into() });
        assert!(d.lsp_changes.is_empty());

        d.lsp_open = true;
        d.lsp_synced = d.version;
        // An insertion is an empty range at a point.
        let at = d.text.line_to_char(1) + 4;
        d.apply_edit(&Edit { start: at, removed: String::new(), inserted: "yz".into() });
        assert_eq!(
            d.lsp_changes,
            vec![Change { line: 1, start_u16: 4, end_line: 1, end_u16: 4, text: "yz".into() }]
        );
        assert_eq!(d.text.line(1).to_string(), "let yzb = 2\n");

        // A replacement covers what it replaced, in the text as the server had
        // it — an emoji is one character here and two units there.
        d.lsp_changes.clear();
        d.lsp_synced = d.version;
        d.apply_edit(&Edit { start: 0, removed: String::new(), inserted: "🙂".into() });
        d.apply_edit(&Edit { start: 5, removed: "x".into(), inserted: "abc".into() });
        assert_eq!(
            d.lsp_changes[1],
            Change { line: 0, start_u16: 6, end_line: 0, end_u16: 7, text: "abc".into() },
            "the second splice is where the first one left it"
        );
    }

    /// The URL a character is inside of, or nothing.
    fn url(d: &Document, at: usize) -> Option<String> {
        match d.link_at(at) {
            Some((_, _, LinkTarget::Url(url))) => Some(url),
            _ => None,
        }
    }

    /// What ctrl held over the text underlines, and what a click on it opens.
    #[test]
    fn a_link_is_what_the_pointer_is_inside_of() {
        let d = doc("see https://example.com/a_b?c=1 for more");
        let (start, end, target) = d.link_at(10).unwrap();
        assert_eq!(target, LinkTarget::Url("https://example.com/a_b?c=1".into()));
        assert_eq!((start, end), (4, 31));
        // Every character of it is the same link, and nothing outside it is.
        for at in start..end {
            assert_eq!(
                url(&d, at).as_deref(),
                Some("https://example.com/a_b?c=1"),
                "at {at}"
            );
        }
        assert!(d.link_at(2).is_none());
        assert!(d.link_at(end + 1).is_none());
    }

    /// A hover answer links what it names, and it writes those links as
    /// `file:` URIs: the word `searchValue` in the answer for `"".replace` is
    /// one. It used to be handed to the desktop, which opened the user's
    /// browser on a `.d.ts` — it is a file, at a line, and the editor has it.
    #[test]
    fn a_file_uri_in_an_answer_opens_here_and_not_in_a_browser() {
        let mut d = doc("(method) String.replace(searchValue: string): string");
        let start = d.text.to_string().find("searchValue").unwrap();
        let end = start + "searchValue".len();
        d.links = vec![crate::syntax::Link {
            line: 0,
            start: start as u32,
            end: end as u32,
            url: "file:///usr/lib/typescript/lib.es5.d.ts#L1234%2C33".into(),
        }];

        let (from, to, target) = d.link_at(start + 3).unwrap();
        assert_eq!((from, to), (start, end));
        assert_eq!(
            target,
            LinkTarget::Path(crate::state::paths::Spec {
                text: "/usr/lib/typescript/lib.es5.d.ts".into(),
                line: Some(1234),
                col: Some(33),
            })
        );
        // A link to the web in the same answer is still the desktop's.
        d.links[0].url = "https://example.com/x".into();
        assert_eq!(url(&d, start + 3).as_deref(), Some("https://example.com/x"));
    }

    #[test]
    fn prose_around_a_link_is_not_part_of_it() {
        // A sentence's full stop, a comment's markers, a bare host.
        assert_eq!(
            url(&doc("Go to https://example.com."), 8).as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            url(&doc("// (see http://x.test/y) below"), 12).as_deref(),
            Some("http://x.test/y")
        );
        assert_eq!(
            url(&doc("docs at www.example.com today"), 10).as_deref(),
            Some("https://www.example.com")
        );
        // A word that merely contains a colon is neither a URL nor a name.
        assert!(doc("foo::bar").link_at(2).is_none());
    }

    /// A file name is a link too — the run the reader can see, line number and
    /// all, and whether there is really a file there is the worker's answer.
    #[test]
    fn a_file_name_is_a_link_and_says_where_in_the_file() {
        let d = doc("at src/main.rs:42:5: expected `;`");
        let (start, end, target) = d.link_at(6).unwrap();
        assert_eq!((start, end), (3, 19));
        let LinkTarget::Path(spec) = target else {
            panic!("a name is a path")
        };
        assert_eq!(spec.text, "src/main.rs");
        assert_eq!((spec.line, spec.col), (Some(42), Some(5)));

        // A name with nothing about it that says "file" is not offered: every
        // word in a file would otherwise be a question for the disk.
        assert!(doc("let value = other").link_at(13).is_none());
        // A suffix, a separator or a `~` is enough for the question to be
        // worth asking; the filesystem gives the answer.
        assert!(matches!(
            doc("see README.md").link_at(6),
            Some((_, _, LinkTarget::Path(_)))
        ));
        assert!(matches!(
            doc("~/notes/today").link_at(3),
            Some((_, _, LinkTarget::Path(_)))
        ));
    }

    /// The hunt is bounded, so one absurd line costs no more than any other.
    #[test]
    fn the_hunt_for_a_link_is_bounded() {
        let d = doc(&"x".repeat(200_000));
        assert!(d.link_at(100_000).is_none());
    }

    /// Where a caret lands when the file is rewritten under it. The ends of
    /// the two texts say everything: what is above the change does not move,
    /// what is below it moves by the difference, and what is inside it keeps
    /// its offset rather than being sent somewhere it was never pointing.
    #[test]
    fn a_reload_maps_a_position_by_what_the_two_texts_agree_on() {
        let map = |old: &str, new: &str, pos: usize| {
            Reload::new(&Rope::from_str(old), &Rope::from_str(new)).map(pos)
        };
        // The rewrite the editor does to its own settings, one character
        // shorter above the caret.
        let old = "a: false\nb: 20000,\n";
        let new = "a: true\nb: 20000,\n";
        assert_eq!(map(old, new, 0), 0);
        assert_eq!(map(old, new, 3), 3, "above the change");
        assert_eq!(map(old, new, 18), 17, "below it, moved with the text");
        assert_eq!(map(old, new, old.chars().count()), new.chars().count());

        // Nothing changed: nothing moves.
        assert_eq!(map(old, old, 12), 12);

        // A whole file replaced by a different one: the ends agree about
        // nothing, so a caret keeps the number it was at, clamped.
        let long = "x".repeat(50);
        assert_eq!(map(&long, "yyyy", 30), 4);
        assert_eq!(map(&long, &"y".repeat(50), 30), 30);
    }
}
