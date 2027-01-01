//! The authoritative buffer. Edits are applied synchronously on the UI thread —
//! a rope splice is sub-microsecond, and routing keystrokes through a worker
//! would only add latency.

use std::collections::HashMap;
use std::path::PathBuf;

use ropey::Rope;

use super::derived::Derived;
use super::history::{Carets, History, Transaction};
use crate::syntax::Language;
use crate::user::settings::SyntaxIndent;
use crate::workers::lsp::{Key, Root, ServerId};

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

/// Where character indices end up after a run of edits has been applied.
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
///
/// Built once for a run of edits and asked about many places, so the text of
/// an edit — a paste of megabytes — is measured once and not once a place.
pub struct Moved {
    /// Start, characters removed, characters put in: in the order applied, or
    /// where `apart`, by their start in the text as it was.
    edits: Vec<(usize, usize, usize)>,
    /// Where each edit's start is once all are in, when they are `apart`.
    landed: Vec<usize>,
}

impl Moved {
    pub fn by(edits: &[Edit]) -> Moved {
        let edits: Vec<_> = edits.iter().map(|e| (e.start, e.removed.chars().count(), e.inserted.chars().count())).collect();
        match apart(&edits) {
            Some(edits) => {
                let (mut put, mut gone) = (0, 0);
                let landed = edits
                    .iter()
                    .map(|&(start, removed, inserted)| {
                        let at = start + put - gone;
                        put += inserted;
                        gone += removed;
                        at
                    })
                    .collect();
                Moved { edits, landed }
            }
            None => Moved { edits, landed: Vec::new() },
        }
    }

    pub fn map(&self, mut pos: usize) -> usize {
        if !self.landed.is_empty() {
            let Some(last) = self.edits.partition_point(|&(start, ..)| start < pos).checked_sub(1) else { return pos };
            let ((start, removed, inserted), landed) = (self.edits[last], self.landed[last]);
            return match pos >= start + removed {
                true => landed + inserted + (pos - start - removed),
                false => landed,
            };
        }
        for &(start, removed, inserted) in &self.edits {
            if pos <= start {
                continue;
            }
            pos = match pos >= start + removed {
                true => pos + inserted - removed,
                false => start,
            };
        }
        pos
    }
}

/// Edits that do not touch one another, by their start in the text as it was,
/// when they were applied from one end to the other: what an edit at many
/// carets is, and what makes a place a search rather than a walk of them all.
fn apart(edits: &[(usize, usize, usize)]) -> Option<Vec<(usize, usize, usize)>> {
    if edits.windows(2).all(|two| two[1].0 + two[1].1 <= two[0].0 && two[1].0 < two[0].0) {
        return Some(edits.iter().rev().copied().collect());
    }
    let (mut put, mut gone) = (0, 0);
    let mut out: Vec<(usize, usize, usize)> = Vec::with_capacity(edits.len());
    for &(start, removed, inserted) in edits {
        let was = (start + gone).checked_sub(put)?;
        if out.last().is_some_and(|&(before, taken, _)| was < before + taken || was == before) {
            return None;
        }
        out.push((was, removed, inserted));
        put += inserted;
        gone += removed;
    }
    Some(out)
}

/// [`Moved`], for one place.
pub fn map_position(pos: usize, edits: &[Edit]) -> usize {
    Moved::by(edits).map(pos)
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

/// How many bytes two texts in pieces share from the front, or from the back
/// with the pieces given last first. Whole characters: never part of one.
///
/// Pieces are compared, not characters: this runs over a whole file when
/// another program appends a line to it.
fn shared<'a>(mut a: impl Iterator<Item = &'a str>, mut b: impl Iterator<Item = &'a str>, back: bool) -> usize {
    let (mut x, mut y) = ("", "");
    let mut same = 0;
    loop {
        while x.is_empty() {
            match a.next() {
                Some(next) => x = next,
                None => return same,
            }
        }
        while y.is_empty() {
            match b.next() {
                Some(next) => y = next,
                None => return same,
            }
        }
        // The most both have here, cut where neither cuts a character.
        let mut n = x.len().min(y.len());
        let fits = |s: &str, n: usize| s.is_char_boundary(if back { s.len() - n } else { n });
        while !(fits(x, n) && fits(y, n)) {
            n -= 1;
        }
        let part = |s: &'a str| if back { &s[s.len() - n..] } else { &s[..n] };
        if n == 0 || part(x) != part(y) {
            let agree = match back {
                false => x.chars().zip(y.chars()).take_while(|(p, q)| p == q).map(|(p, _)| p.len_utf8()).sum::<usize>(),
                true => {
                    x.chars().rev().zip(y.chars().rev()).take_while(|(p, q)| p == q).map(|(p, _)| p.len_utf8()).sum()
                }
            };
            return same + agree;
        }
        same += n;
        (x, y) = match back {
            false => (&x[n..], &y[n..]),
            true => (&x[..x.len() - n], &y[..y.len() - n]),
        };
    }
}

/// A [`Reload`] worked out ahead, and the text it is from.
pub struct Compared {
    was: Rope,
    moved: Reload,
}

impl Compared {
    pub fn new(was: Rope, now: &Rope) -> Compared {
        Compared { moved: Reload::new(&was, now), was }
    }

    /// What it says of `text`, unless that is no longer the text it is from.
    pub fn of(self, text: &Rope) -> Option<Reload> {
        self.was.is_instance(text).then_some(self.moved)
    }
}

impl Reload {
    pub fn new(old: &Rope, new: &Rope) -> Reload {
        let (old_len, new_len) = (old.len_chars(), new.len_chars());
        let same = shared(old.chunks(), new.chunks(), false);
        let head = old.byte_to_char(same);
        fn back(rope: &Rope) -> ropey::iter::Chunks<'_> {
            let mut chunks = rope.chunks_at_byte(rope.len_bytes()).0;
            while chunks.next().is_some() {}
            chunks.reversed()
        }
        let same = shared(back(old), back(new), true);
        let tail = old_len - old.byte_to_char(old.len_bytes() - same);
        // The two may meet: what a repeated line shares with itself.
        let tail = tail.min(old_len.min(new_len) - head);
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
    /// The severity it is counted and walked under: a hint is a notice, as
    /// information is.
    pub fn reads_as(self) -> Severity {
        match self {
            Severity::Hint => Severity::Info,
            other => other,
        }
    }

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
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineEnding {
    /// `\n` — everything but Windows, and the default for a new buffer.
    #[default]
    Lf,
    /// `\r\n`.
    Crlf,
    /// `\r` alone: classic Mac, and still in the wild.
    Cr,
}

pub const BYTE_ORDER_MARK: char = '\u{feff}';

/// A server's edits as runs of `text`, top to bottom, their lines ended as the
/// text's are. `None` when two of them want the same run: all of them or none.
pub fn placed(text: &Rope, ending: LineEnding, edits: &[(crate::workers::lsp::Span, String)]) -> Option<Vec<(usize, usize, String)>> {
    // A column past the text of a line is its end, and a CR and its LF are one
    // break: no edit of a server's is meant to part them.
    let place = |line: usize, column: usize| {
        let at = char_of_lsp(text, line, column);
        let parts = at > 0 && text.get_char(at - 1) == Some('\r') && text.get_char(at) == Some('\n');
        at - usize::from(parts)
    };
    // What goes in at the top goes in after a byte order mark, which is one
    // nowhere else.
    let marked = text.get_char(0) == Some(BYTE_ORDER_MARK);
    let mut runs: Vec<(usize, usize, String)> = edits
        .iter()
        .map(|(span, new)| {
            let start = place(span.line, span.character).max(usize::from(marked && !new.starts_with(BYTE_ORDER_MARK)));
            (start, place(span.end_line, span.end_character).max(start), ending.applied(new))
        })
        .collect();
    runs.sort_by_key(|(start, end, _)| (*start, *end));
    // The same replacement said twice is one; two insertions may be meant.
    runs.dedup_by(|b, a| a == b && a.0 < a.1);
    runs.windows(2).all(|pair| pair[1].0 >= pair[0].1).then_some(runs)
}

/// The character a server's line and UTF-16 column name. A column past the end
/// of a line is the end of what is written on it, and a line past the last is
/// the end of the file, which is how a server says "all of it".
pub fn char_of_lsp(text: &Rope, line: usize, u16_col: usize) -> usize {
    if line >= text.len_lines() {
        return text.len_chars();
    }
    let start = text.line_to_char(line);
    let end = start + text.line(line).len_chars();
    let target = text.char_to_utf16_cu(start) + u16_col;
    // Between the two halves of a `\r\n` is a place, and one our own changes
    // name; past them is not.
    match target < text.char_to_utf16_cu(end) {
        true => text.utf16_cu_to_char(target),
        false => start + content_len(text.line(line)),
    }
}

/// The other way round: the line and UTF-16 column of a character.
fn lsp_of_char(text: &Rope, at: usize) -> (usize, usize) {
    let at = at.min(text.len_chars());
    let line = text.char_to_line(at);
    (line, text.char_to_utf16_cu(at) - text.char_to_utf16_cu(text.line_to_char(line)))
}

/// Text with its lines ended as the clipboard ends them.
pub fn plain(text: String) -> String {
    match text.contains('\r') {
        true => text.replace("\r\n", "\n").replace('\r', "\n"),
        false => text,
    }
}

impl LineEnding {
    /// Text from somewhere else, with its lines ended this way.
    pub fn applied(self, text: &str) -> String {
        let plain = text.replace("\r\n", "\n");
        match self {
            LineEnding::Lf => plain,
            _ => plain.replace('\n', self.as_str()),
        }
    }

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
    /// `None` where no line ends at all.
    pub fn detect(text: &Rope) -> Option<LineEnding> {
        // One line, capped: a minified file is one line, and its first
        // terminator may be a megabyte in.
        for (at, c) in text.chars().take(4096).enumerate() {
            match c {
                '\r' => {
                    return Some(match text.get_char(at + 1) {
                        Some('\n') => LineEnding::Crlf,
                        _ => LineEnding::Cr,
                    })
                }
                '\n' => return Some(LineEnding::Lf),
                _ => {}
            }
        }
        None
    }
}

/// What this file is indented with, as its own lines say it: what most of them
/// begin with, and the step most of those with spaces go in by. The search is
/// capped: a file is consistent about this from early on, and scanning a whole
/// document to find out is exactly the cost this editor does not pay.
///
/// Nothing said in either is a file with nothing indented in it — a new one, a
/// flat one — or one that does not settle it, and what answers instead is the
/// settings of its syntax (`by_syntax`). A file that *has* said is
/// never argued with, whatever the settings prefer.
pub fn detect_indent(text: &Rope) -> SyntaxIndent {
    const LINES: usize = 1000;
    // Deeper than this is a table or a banner, and a line may be all blanks.
    const DEEPEST: usize = 100;
    const STEPS: std::ops::RangeInclusive<usize> = 2..=8;
    let (mut tabbed, mut spaced) = (0usize, 0usize);
    let mut steps = [0usize; *STEPS.end() + 1];
    // How far in the last line with text was, when spaces say it.
    let mut above = Some(0);
    for line in text.lines().take(LINES) {
        let mut chars = line.chars().take(DEEPEST);
        let mut spaces = 0usize;
        let first = loop {
            match chars.next() {
                Some(' ') => spaces += 1,
                other => break other,
            }
        };
        match first {
            None | Some('\n' | '\r') => {}
            Some('\t') => {
                tabbed += usize::from(spaces == 0);
                above = None;
            }
            // The stars down the side of a comment, lined up with its opening.
            Some('*') if spaces > 0 => {}
            Some(_) => {
                spaced += usize::from(spaces > 1);
                if let Some(step) = above.and_then(|above| spaces.checked_sub(above)).filter(|step| STEPS.contains(step)) {
                    steps[step] += 1;
                }
                above = Some(spaces);
            }
        }
    }
    let tabs = (tabbed + spaced > 0).then_some(tabbed > spaced);
    let most = steps.iter().copied().max().unwrap_or(0);
    let mut widest = STEPS.filter(|step| steps[*step] == most);
    let width = match (widest.next(), widest.next()) {
        (Some(step), None) if tabs == Some(false) => Some(step),
        _ => None,
    };
    SyntaxIndent { tabs, width }
}

/// The text up to a bracket that closes one opened before it: `(see URL)`.
fn own_brackets(url: &str) -> &str {
    let mut open = 0usize;
    let end = url.char_indices().find(|(_, c)| match c {
        '(' => {
            open += 1;
            false
        }
        ')' if open == 0 => true,
        ')' => {
            open -= 1;
            false
        }
        _ => false,
    });
    end.map_or(url, |(at, _)| &url[..at])
}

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
#[derive(Default)]
pub enum Touched {
    /// Every line: the state a file arrives in.
    #[default]
    All,
    /// These lines, sorted and unique.
    Lines(Vec<usize>),
}

/// Past this many separate lines, remembering which ones costs more than
/// reading them all would.
const MAX_TOUCHED: usize = 4096;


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
        if lines.len() + added > MAX_TOUCHED {
            *self = Touched::All;
            return;
        }
        // Put in where they belong: with a caret on each of a thousand lines
        // this is asked a thousand times a keystroke.
        let from = lines.partition_point(|at| *at < line);
        let to = from + lines[from..].partition_point(|at| *at <= line + added);
        if to - from != added + 1 {
            lines.splice(from..to, line..=line + added);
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
    /// The page that explains it.
    pub page: Option<String>,
    /// Code nothing uses, drawn faded.
    pub unused: bool,
    /// Something that should not be used any more, drawn struck through.
    pub deprecated: bool,
    /// Other places this is about, and what each has to do with it.
    pub related: Vec<(crate::workers::lsp::Loc, String)>,
    /// Whose word it is, and how it came.
    pub by: ServerId,
    pub said: Channel,
}

/// A colour written in the text, from its first character to past its last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tint {
    pub start: usize,
    pub end: usize,
    pub rgba: [u8; 4],
}

/// A colour in the text that could be picked again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swatch {
    pub tint: Tint,
    /// How it is written. `None` is a way only the server that found it knows.
    pub notation: Option<crate::syntax::color::Notation>,
}

impl Swatch {
    /// Whether another colour can be written in its place.
    pub fn pickable(&self) -> bool {
        self.notation.is_none_or(|notation| crate::syntax::color::format(self.tint.rgba, notation).is_some())
    }
}

/// What the server has said about a file, and the two numbers the status bar
/// puts on the screen.
///
/// The counts are here rather than worked out where they are drawn because the
/// status bar draws them every frame, and they change only when the server says
/// something new. Built together with the list, from the list, so
/// there is no arrangement in which they disagree with it.
#[derive(Debug, Default)]
pub struct Diagnostics {
    items: Vec<Diagnostic>,
    /// How many of each severity, in the order `Severity` is written.
    counts: [usize; 4],
    ends: Ends,
}

/// The line each of a run of diagnostics ends on, and the furthest of every
/// pair, and of every pair of those: those reaching a line are found without
/// reading the ones that stop short of it. One as long as the file would
/// otherwise have every row look at all of those above it.
#[derive(Debug, Default)]
struct Ends {
    /// A binary tree, the root at 1 and the children of `at` at `2 * at` and
    /// the one after; the ends themselves are its second half.
    furthest: Vec<usize>,
}

impl Ends {
    fn of(items: &[Diagnostic]) -> Ends {
        let leaves = items.len().next_power_of_two();
        let mut furthest = vec![0; leaves * 2];
        for (leaf, item) in furthest[leaves..].iter_mut().zip(items) {
            *leaf = item.end_line;
        }
        for at in (1..leaves).rev() {
            furthest[at] = furthest[at * 2].max(furthest[at * 2 + 1]);
        }
        Ends { furthest }
    }

    fn set(&mut self, index: usize, end: usize) {
        let mut at = self.furthest.len() / 2 + index;
        self.furthest[at] = end;
        while at > 1 {
            at /= 2;
            self.furthest[at] = self.furthest[at * 2].max(self.furthest[at * 2 + 1]);
        }
    }

    /// The first from `index` on that ends on `line` or after it.
    fn reaching(&self, index: usize, line: usize) -> Option<usize> {
        let leaves = self.furthest.len() / 2;
        if index >= leaves {
            return None;
        }
        let mut at = leaves + index;
        // Up and to the right until something there reaches, then down to it.
        while self.furthest[at] < line {
            while at % 2 == 1 {
                at /= 2;
            }
            if at == 0 {
                return None;
            }
            at += 1;
        }
        while at < leaves {
            at *= 2;
            if self.furthest[at] < line {
                at += 1;
            }
        }
        Some(at - leaves)
    }
}

/// How a server came to say something: a file's complaints arrive unasked, as
/// answers, or both, and each way replaces only what it said before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Channel {
    #[default]
    Pushed,
    Pulled,
}

impl From<Vec<Diagnostic>> for Diagnostics {
    fn from(mut items: Vec<Diagnostic>) -> Diagnostics {
        // One that ends before it starts, which a server may say, is a point.
        for item in &mut items {
            (item.end_line, item.end_u16) = (item.end_line, item.end_u16).max((item.line, item.start_u16));
        }
        let mut counts = [0; 4];
        for item in &items {
            counts[item.severity as usize] += 1;
        }
        Diagnostics {
            counts,
            ends: Ends::of(&items),
            items,
        }
    }
}

impl Diagnostics {
    /// How many read as `severity` (`Severity::reads_as`).
    pub fn count(&self, severity: Severity) -> usize {
        let all = [Severity::Error, Severity::Warning, Severity::Info, Severity::Hint];
        all.into_iter().filter(|each| each.reads_as() == severity).map(|each| self.counts[each as usize]).sum()
    }

    /// Every place, start and end, as `to` has it: `true` for a start.
    fn carry(&mut self, to: impl Fn((usize, usize), bool) -> (usize, usize)) {
        for item in &mut self.items {
            (item.line, item.start_u16) = to((item.line, item.start_u16), true);
            (item.end_line, item.end_u16) = to((item.end_line, item.end_u16), false).max((item.line, item.start_u16));
        }
        self.ends = Ends::of(&self.items);
    }

    /// Follow a change to the text. Only what reaches past where it starts,
    /// and, where no line was added or taken, only what is on its lines.
    fn shift(&mut self, shift: &Shift) {
        let moves_lines = shift.end.0 != shift.new_end.0;
        let mut next = self.ends.reaching(0, shift.start.0);
        while let Some(index) = next {
            let Some(item) = self.items.get_mut(index) else { break };
            if !moves_lines && item.line > shift.end.0 {
                break;
            }
            let from = shift.map((item.line, item.start_u16), true);
            let to = shift.map((item.end_line, item.end_u16), false).max(from);
            (item.line, item.start_u16) = from;
            (item.end_line, item.end_u16) = to;
            self.ends.set(index, to.0);
            next = self.ends.reaching(index + 1, shift.start.0);
        }
    }
}

/// Where a change to the text moved the places after it, as a server counts
/// them: lines, and UTF-16 units along one.
#[derive(Clone, Copy, Debug)]
struct Shift {
    start: (usize, usize),
    end: (usize, usize),
    new_end: (usize, usize),
}

impl Shift {
    fn of(change: &Change) -> Shift {
        let start = (change.line, change.start_u16);
        // The breaks the rope has: a CR on its own is one.
        let mut feeds = 0;
        let mut last = change.text.as_str();
        while let Some(at) = last.find(['\n', '\r']) {
            feeds += 1;
            last = &last[at + if last[at..].starts_with("\r\n") { 2 } else { 1 }..];
        }
        let units: usize = last.chars().map(char::len_utf16).sum();
        let new_end = match feeds {
            0 => (start.0, start.1 + units),
            _ => (start.0 + feeds, units),
        };
        Shift { start, end: (change.end_line, change.end_u16), new_end }
    }

    /// A place inside what was replaced is where that began. `pushed` says
    /// what text arriving exactly at a place does to it: a mark's start goes
    /// along, its end stays.
    fn map(&self, at: (usize, usize), pushed: bool) -> (usize, usize) {
        if at < self.start || (at == self.start && !pushed) {
            return at;
        }
        if at < self.end {
            return self.start;
        }
        match at.0 == self.end.0 {
            true => (self.new_end.0, self.new_end.1 + at.1 - self.end.1),
            false => (self.new_end.0 + at.0 - self.end.0, at.1),
        }
    }
}

impl Correction {
    /// Follow a change to the text; `false` when it was made in the words this
    /// is about, which are others now.
    fn shift(&mut self, shift: &Shift) -> bool {
        let (start, end) = ((self.line, self.start_u16), (self.end_line, self.end_u16));
        (self.line, self.start_u16) = shift.map(start, true);
        (self.end_line, self.end_u16) = shift.map(end, false);
        shift.start >= end || shift.end <= start
    }
}

impl std::ops::Deref for Diagnostics {
    type Target = [Diagnostic];
    fn deref(&self) -> &[Diagnostic] {
        &self.items
    }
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

/// The item starting strictly past `at`, or the last before it when `back`,
/// wrapping round so a cycle keeps cycling. Strictly, so pressing again moves on.
fn next_along<'a, T, I>(at: usize, back: bool, items: impl Fn() -> I) -> Option<&'a T>
where
    I: Iterator<Item = (usize, &'a T)>,
{
    match back {
        false => items()
            .filter(|(start, _)| *start > at)
            .min_by_key(|(start, _)| *start)
            .or_else(|| items().min_by_key(|(start, _)| *start)),
        true => items()
            .filter(|(start, _)| *start < at)
            .max_by_key(|(start, _)| *start)
            .or_else(|| items().max_by_key(|(start, _)| *start)),
    }
    .map(|(_, item)| item)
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
    /// A row of an outline: the symbol it lists, by its index.
    Symbol(usize),
}

/// What a server's word on a document hangs on: its text, and how often what
/// servers say went stale, a new one coming up included.
pub type Standing = (u64, u64);

/// What an outline tab lists: the symbols of another document, and the version
/// of it they describe.
pub struct Outline {
    pub source: DocId,
    pub symbols: Vec<crate::workers::lsp::Symbol>,
    /// What the source was when it was last asked about, and what it was for
    /// the symbols there are; `None` before the first answer.
    pub asked: Option<Standing>,
    pub listed: Option<Standing>,
    /// The caret and version the row was last picked for, so an unmoved caret
    /// costs nothing.
    pub followed: Option<(usize, u64)>,
}

impl Outline {
    /// The tab's text: a row per symbol, indented by its depth.
    pub fn text(&self) -> String {
        if self.symbols.is_empty() {
            return "no symbols\n".into();
        }
        self.symbols
            .iter()
            .map(|s| format!("{}{} {}\n", "  ".repeat(s.depth), crate::workers::lsp::kind_name(s.kind), s.name))
            .collect()
    }
}

/// See `Document::chosen`.
#[derive(Default)]
pub struct Chosen {
    pub syntax: bool,
    pub indent: SyntaxIndent,
    pub ending: bool,
    pub encoding: bool,
}

pub struct Document {
    pub path: Option<PathBuf>,
    /// What another program writes to its file is not read, until it is asked
    /// for or followed again.
    pub is_held: bool,
    /// What to call it when there is no file to name it after.
    pub label: Option<String>,
    pub text: Rope,
    /// Bumped on every edit. Worker replies carrying a different version are stale.
    pub version: u64,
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
    /// The file was looked for and is not there: deleted or moved away under
    /// the buffer. Unsaved, since closing would lose the only copy left.
    pub gone: bool,
    /// What the file is read and written in; `None` is UTF-8.
    pub encoding: Option<super::encoding::Enc>,
    pub language: Language,

    pub highlights: super::highlights::Highlights,
    /// The version each server last spoke about, by each [`Channel`].
    diagnosed: HashMap<(ServerId, Channel), u64>,
    /// What the language server has complained about, **sorted by line** and
    /// then by column and severity — `workers::lsp::parse_diagnostics` sorts
    /// before sending, and everything here relies on it: the gutter marks are
    /// found by binary search over the lines on screen (`diagnostics_in`), and
    /// the worst on a line is the first of the ones on it.
    pub diagnostics: Derived<Diagnostics>,
    /// What the prose checker says about the prose on screen. Windowed the way
    /// the highlights are — it is computed *from* them — so it describes the
    /// same span of lines the colours do, and is dropped the moment the text
    /// under it changes.
    pub corrections: Derived<Vec<Correction>>,
    /// Set on an outline tab's document: what it lists.
    pub outline: Option<Box<Outline>>,
    /// The windows and the version the last check went out for, so scrolling
    /// inside what has already been asked about costs nothing and a frame does
    /// not re-ask sixty times a second.
    pub prose_sent: Option<(Vec<(usize, usize)>, u64)>,

    /// What this buffer can be taken back through, and which of those states
    /// its file holds. Everything about the two stacks is [`History`]'s: the
    /// running weight, the ids, the run in progress and the saved state have
    /// to agree with each other, and none of that can be got right from out
    /// here.
    pub history: History,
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

    /// What was edited since the colourer was last sent this document. It
    /// resumes from a saved parse state at or before the first line of it, so
    /// this is how an edit at the bottom of a long file costs the bottom of a
    /// long file — and finds its way back to the states below an edit, so one
    /// at the top does not cost the whole file either.
    pub dirty: crate::workers::highlight::Dirty,
    /// The wrapped rows of its long lines, for this version of the text.
    pub wraps: crate::tabs::editor::WrapCache,
    /// What the colourer says it is actually using — the name of the Sublime
    /// syntax. Reported rather than assumed, so the status bar cannot claim a
    /// language the colours disagree with.
    pub syntax: Option<std::sync::Arc<str>>,
    /// The language of that syntax, where it says more than the name does.
    coloured_as: Option<Language>,
    /// What that syntax says a comment is and how it indents, out of the
    /// `.tmPreferences` Sublime ships beside its definitions. Reported by the
    /// colourer with the colours, for the reason written at
    /// [`crate::syntax::sublime::Syntaxes::rules_for`]: the metadata is filed
    /// under a scope, and resolving a scope needs the set.
    ///
    /// `None` until the first window of colours arrives, and for a composed
    /// document, which is several languages. Ctrl+/ falls back to
    /// [`Language::line_comment`] there.
    pub syntax_rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>,
    /// A syntax somebody named for *this* document, from the status bar. It
    /// beats the extension, the pin on the extension and the first line — it is
    /// the most specific thing anyone has said about this file — and `None` is
    /// the ordinary case of nobody having said anything.
    pub syntax_choice: Option<std::sync::Arc<str>>,
    /// The language servers that were told of it, in the order they are asked:
    /// decided when it is announced, and what it goes on talking to, so that a
    /// `didChange` can never land on a server that never heard of the file. All
    /// of one project.
    pub servers: Vec<Key>,
    /// The block of code in this Markdown file last asked about.
    pub embedded: Option<Embedded>,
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

    /// Grows each time a server this is open in hears of another file: what it
    /// says here may have been read there.
    pub beside: u64,

    /// Line runs with a grammar of their own — empty for a file, which is one
    /// language throughout, and for a hover, which is markdown throughout. The
    /// install offer is not: its prose is markdown and the command it would run
    /// is shell.
    pub segments: Vec<crate::syntax::Segment>,
    /// Runs drawn heavier than the rest — a hover's `**bold**`, once the
    /// markers are gone. Sorted by line, and empty for a file.
    pub emphasis: Vec<crate::syntax::Emphasis>,
    /// How far in the rows a line wraps to start, by line: a list's words stay
    /// clear of its bullets. Sorted, and empty for a file.
    pub hangs: Vec<(usize, u32)>,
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
    /// The first line each of the last few versions changed, newest last —
    /// what lets something drawn at an older version keep what lies above the
    /// edit (`changed_since`). Only `apply_edit` writes it, so a version made
    /// any other way is a gap, and a gap is the answer "all of it".
    changes: std::collections::VecDeque<(u64, usize)>,
    /// The same versions as the places they moved, for what a server says
    /// about one of them after the next. Only while a server has the file.
    shifts: std::collections::VecDeque<(u64, Shift)>,
    /// The blocks a server says fold, by their first and last line, and the
    /// colours it says are written here. Kept in order, and moved with the text
    /// until the next answer replaces them.
    pub blocks: Vec<(usize, usize)>,
    pub tints: Vec<Tint>,
    /// What this file ends its lines with — detected when it is read, changed
    /// from the status bar, and what a newline typed into it inserts.
    pub line_ending: LineEnding,
    /// What this file is indented with, as its own lines say it. Part of the
    /// answer: [`crate::state::AppState::indent_said`] has the rest.
    pub indent: SyntaxIndent,
    /// What the project's `.editorconfig` says of it.
    pub config: crate::user::editor_config::EditorConfig,
    /// Which of the answers above the user gave by hand, rather than the file.
    /// Those come back with the session; the rest are found out again.
    pub chosen: Chosen,
    /// Text we composed rather than read: there is nothing behind it to write
    /// back to, so editing it would only lose it.
    pub read_only: bool,
    /// What its file holds, when that is a picture: there is no text then, and
    /// nothing here may ever write the file.
    pub picture: Option<Box<crate::workers::pictures::Picture>>,
    /// The branch of the repository this file lives in, as the status line
    /// reports it. `None` until the answer lands, and for a file under no
    /// repository at all — which is most files.
    ///
    /// Held here rather than in a cache keyed by folder because it belongs to
    /// the document exactly as the language does: the document moves, and the
    /// answer moves with it or is asked for again. Nothing walks a repository
    /// to fill it in.
    pub git_branch: Option<String>,
    /// How it differs from what git has of its file.
    pub against: super::diff::AgainstGit,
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
    /// The buffer whose differences with its file these are.
    pub disk_diff_of: Option<DocId>,
    /// The language server whose log this is — its name, and a language and
    /// project that reach it — so reading the log again lands here, and a
    /// reload reads it again.
    pub server_log: Option<(String, Key)>,
    /// The commit this buffer is the message for.
    ///
    /// A commit message is a subject, a blank line and prose, so it is written
    /// in a buffer like any other text — and saving it is the commit, there
    /// being no file under it to write. Closing the tab abandons it, which is
    /// why nothing about it is kept anywhere else.
    pub commit: Option<Box<crate::git::Pending>>,
    /// What a find in files found, when this is the tab it answers into: its
    /// blocks, each linked to the lines of the file it shows (`state::linked`).
    pub linked: Option<Box<crate::state::linked::Linked>>,
}

impl Document {
    pub fn of_picture(path: PathBuf, picture: crate::workers::pictures::Picture) -> Self {
        Document { read_only: true, picture: Some(Box::new(picture)), ..Document::new(Some(path), Rope::new()) }
    }

    /// Text we made, with no file to come back to.
    pub fn is_composed(&self) -> bool {
        self.read_only && self.picture.is_none()
    }

    /// The same, ending its lines with `ending` where none of it says how.
    pub fn ending_in(path: Option<PathBuf>, text: Rope, ending: LineEnding) -> Self {
        let line_ending = LineEnding::detect(&text).unwrap_or(ending);
        Document { line_ending, ..Document::new(path, text) }
    }

    pub fn new(path: Option<PathBuf>, text: Rope) -> Self {
        let line_ending = LineEnding::detect(&text).unwrap_or_default();
        let indent = detect_indent(&text);
        let language = path
            .as_deref()
            .map(Language::from_path)
            .unwrap_or(Language::PlainText);
        Document {
            is_held: false,
            against: Default::default(),
            path,
            label: None,
            text,
            version: 1,
            // Whoever built this rope says what it and the file agree on: a
            // read knows, and a buffer made out of thin air has nothing to say.
            disk: None,
            gone: false,
            encoding: None,
            language,
            highlights: Default::default(),
            diagnosed: HashMap::new(),
            diagnostics: Derived::default(),
            corrections: Derived::default(),
            outline: None,
            prose_sent: None,
            history: History::default(),
            replaced: false,
            dirty: crate::workers::highlight::Dirty::ALL,
            wraps: Default::default(),
            syntax_rules: None,
            syntax: None,
            syntax_choice: None,
            coloured_as: None,
            chosen: Chosen::default(),
            servers: Vec::new(),
            embedded: None,
            lsp_dirty: false,
            lsp_changes: Vec::new(),
            lsp_synced: 0,
            beside: 0,
            segments: Vec::new(),
            emphasis: Vec::new(),
            hangs: Vec::new(),
            links: Vec::new(),
            rules: Vec::new(),
            bands: Vec::new(),
            touched: Touched::All,
            blocks: Vec::new(),
            tints: Vec::new(),
            changes: Default::default(),
            shifts: Default::default(),
            line_ending,
            indent,
            config: Default::default(),
            read_only: false,
            picture: None,
            git_branch: None,
            git: None,
            disk_diff_of: None,
            server_log: None,
            commit: None,
            linked: None,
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

    /// A composed document holding what markdown came to.
    pub fn rendered(title: String, rendered: crate::syntax::markdown::Rendered, language: Language) -> Self {
        Document {
            emphasis: rendered.emphasis,
            links: rendered.links,
            rules: rendered.rules,
            hangs: rendered.hangs,
            ..Document::composed(title, Rope::from_str(&rendered.text), language, rendered.segments)
        }
    }

    /// Draw one argument of the signature this holds heavier than the rest.
    pub fn mark_argument(&mut self, label: &str, run: (usize, usize)) {
        // The signature is the first block of code there is.
        let Some(code) = self.segments.iter().find(|segment| segment.language != Language::PlainText) else {
            return;
        };
        let lines: Vec<String> =
            (code.start_line..code.end_line).map(|line| self.text.line(line).to_string()).collect();
        let first = code.start_line;
        let runs = crate::syntax::signature::followed(label, run, &lines);
        self.emphasis.extend(runs.into_iter().map(|(line, start, end)| crate::syntax::Emphasis {
            line: first + line,
            start: start as u32,
            end: end as u32,
            slanted: false,
        }));
        self.emphasis.sort_by_key(|run| (run.line, run.start));
    }

    /// How far in the rows a line wraps to start.
    pub fn hang(&self, line: usize) -> usize {
        match self.hangs.binary_search_by_key(&line, |(at, _)| *at) {
            Ok(found) => self.hangs[found].1 as usize,
            Err(_) => 0,
        }
    }

    /// Put new text in a composed document in place of what it held: a
    /// fresh answer to the same question, landing in the tab that asked.
    pub fn refill(&mut self, text: Rope) {
        self.text = text;
        self.version += 1;
        // The history described the last answer, which is not this one.
        self.history.forget();
        self.history.mark_saved();
        self.replaced = true;
        self.dirty.everything_from(0);
        // Lines that did not change are already right when the frame lands,
        // instead of the tab going white and coming back coloured.
        self.highlights.stale();
    }

    /// Whether the colourer has answered for this document yet: colours kept
    /// from the last run are drawn before it has, and do not stop it being asked.
    pub fn colourer_answered(&self) -> bool {
        // A tab of results is coloured in runs worked out per request, and
        // names no syntax: a map in hand is its answer.
        self.syntax.is_some()
            || !self.segments.is_empty()
            || (self.linked.is_some() && self.highlights.get().is_some())
    }

    /// Put back what was chosen for it by hand.
    pub fn choose(&mut self, syntax: Option<&str>, indent: SyntaxIndent) {
        if let Some(syntax) = syntax {
            self.syntax_choice = Some(syntax.into());
            self.chosen.syntax = true;
        }
        self.chosen.indent = indent;
    }

    /// What it is written in. In UTF-8 the byte order mark is in the text.
    pub fn written_in(&self) -> super::encoding::Enc {
        self.encoding.unwrap_or(match self.is_marked() {
            true => super::encoding::Enc::UTF_8_MARKED,
            false => super::encoding::Enc::UTF_8,
        })
    }

    pub fn is_marked(&self) -> bool {
        self.text.get_char(0) == Some(BYTE_ORDER_MARK)
    }

    /// Whether closing this would lose anything: work typed here, or a file
    /// that has gone from disk and lives only in this buffer now.
    pub fn is_dirty(&self) -> bool {
        self.gone || self.edited()
    }

    /// What the worker is told the file last held. Nothing, once it has gone,
    /// so whatever turns up at the path again is answered rather than matched.
    pub fn known(&self) -> Option<u64> {
        if self.gone { None } else { self.disk }
    }

    /// Whether the text has moved on from the state its file was last known to
    /// hold — the history's question, which a deleted file does not change.
    pub fn edited(&self) -> bool {
        // A buffer with no path and nothing in it has nothing to lose: there is
        // no file it is out of step with, and no text that would be written to
        // one. Typing into it and deleting it again puts it back to that, and
        // the tab should stop claiming otherwise — the marker is a promise that
        // closing this tab throws work away, and here it would throw away
        // nothing. It also means such a tab closes without a question.
        if self.path.is_none() && self.text.len_chars() == 0 {
            return false;
        }
        !self.history.is_saved()
    }

    /// Take on a history that was kept for this file — from `undo.bin`, or
    /// from a tab of this file that was closed earlier in this run.
    ///
    /// A buffer that agreed with its file before this still does: taking on a
    /// history does not move a character of the text, only the way back
    /// through it. A buffer that did *not* — unsaved text a session put back —
    /// cannot say which state down the stack matched the file, and stays
    /// modified until it is written.
    pub fn adopt(&mut self, undo: Vec<Transaction>, redo: Vec<Transaction>) {
        let clean = !self.edited();
        self.history.adopt(undo, redo);
        if clean {
            self.history.mark_saved();
        }
    }

    /// Take one step back, applying it to the text: the carets it was recorded
    /// with, and the edits that undid it in the order they ran. Every view of
    /// this document maps what it holds through those edits — the one that
    /// asked included, unless the carets turn out to be its own.
    pub fn undo(&mut self) -> Option<(Carets, Vec<Edit>)> {
        let (carets, edits) = self.history.back()?;
        self.apply_edits(&edits);
        Some((carets, edits))
    }

    /// And one step forward again.
    pub fn redo(&mut self) -> Option<(Carets, Vec<Edit>)> {
        let (carets, edits) = self.history.forward()?;
        self.apply_edits(&edits);
        Some((carets, edits))
    }

    /// Text the user is writing that was never saved: no file, and not an answer
    /// of git's, a server's or a search's.
    pub fn is_untitled(&self) -> bool {
        self.path.is_none() && !self.read_only && self.linked.is_none() && self.git.is_none() && self.server_log.is_none()
    }

    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .or_else(|| self.label.clone())
            .unwrap_or_else(|| "untitled".to_string())
    }

    /// A name to save it under: its own, or what it is called without what no
    /// system takes in one.
    pub fn file_name(&self) -> String {
        if self.path.is_some() {
            return self.title();
        }
        const REFUSED: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
        let title = self.title();
        let named = title.split(|c: char| c.is_control() || REFUSED.contains(&c)).map(str::trim).filter(|part| !part.is_empty());
        let name = named.collect::<Vec<_>>().join(" ");
        match name.trim_matches(['.', ' ']) {
            "" => "untitled".to_string(),
            name => name.to_string(),
        }
    }

    pub fn len_chars(&self) -> usize {
        self.text.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.text.len_lines()
    }

    /// Convert an LSP (line, UTF-16 column) back to a character index, clamped.
    pub fn char_of_lsp(&self, line: usize, u16_col: usize) -> usize {
        char_of_lsp(&self.text, line, u16_col)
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

    /// The diagnostics with any of `line` in them, wherever they start.
    pub fn diagnostics_over(&self, line: usize) -> impl Iterator<Item = &Diagnostic> {
        self.diagnostics.get().into_iter().flat_map(move |items| {
            let started = items.partition_point(|d| d.line <= line);
            let reaching = move |from| items.ends.reaching(from, line).filter(|at| *at < started);
            std::iter::successors(reaching(0), move |at| reaching(at + 1)).map(|at| &items[at])
        })
    }

    /// The prose checker's marks that start on `line`. In the order of the
    /// text, like the diagnostics.
    pub fn corrections_on(&self, line: usize) -> &[Correction] {
        let items = self.corrections.get().map(Vec::as_slice).unwrap_or_default();
        let first = items.partition_point(|c| c.line < line);
        &items[first..first + items[first..].partition_point(|c| c.line == line)]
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
        next_along(at, back, || {
            items
                .iter()
                .filter(|d| want.is_none_or(|s| d.severity.reads_as() == s))
                .map(|d| (self.char_of_lsp(d.line, d.start_u16), d))
        })
    }

    /// The prose checker's next misspelling from `at`, the way
    /// [`Document::next_diagnostic`] cycles problems. The checker reads the
    /// window that was coloured, so these are the marks it has, not the file's.
    pub fn next_misspelling(&self, at: usize, back: bool) -> Option<&Correction> {
        let items = self.corrections.get()?;
        next_along(at, back, || {
            items
                .iter()
                .filter(|c| c.misspelling)
                .map(|c| (self.correction_range(c).0, c))
        })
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
        lsp_of_char(&self.text, char_idx)
    }

    /// Which line a character index is on, clamped. `O(log n)` in the rope,
    /// never a scan.
    pub fn line_of(&self, char_idx: usize) -> usize {
        self.text.char_to_line(char_idx.min(self.len_chars()))
    }

    /// As announced to the main server of its language, in a project.
    #[cfg(test)]
    pub fn told_in(&mut self, root: Root) {
        let by = crate::workers::lsp::Registry::default().key(self.language, root.clone());
        self.servers = vec![by.unwrap_or(("nobody".into(), root))];
    }

    /// The same, where it already was.
    #[cfg(test)]
    pub fn told(&mut self) {
        self.told_in(self.lsp_root());
    }

    /// The language it is written in: what somebody chose, or its name says,
    /// else what the colourer found in it. Who its servers are goes by this.
    pub fn spoken(&self) -> Language {
        self.coloured_as.unwrap_or(self.language)
    }

    /// What its name says it is, or somebody did, until the colourer knows better.
    pub fn speak(&mut self, language: Language) {
        self.language = language;
        self.coloured_as = None;
    }

    /// What the colourer says it is, and how that is commented and indented:
    /// together, always, or Ctrl+/ would insert one language's token in another.
    /// `language` where it says more than the name does.
    pub fn colour_as(&mut self, syntax: std::sync::Arc<str>, rules: Option<std::sync::Arc<crate::syntax::SyntaxRules>>, language: Option<Language>) {
        self.syntax = Some(syntax);
        self.syntax_rules = rules;
        self.coloured_as = language;
    }

    /// Whether any server was told of it.
    pub fn lsp_open(&self) -> bool {
        !self.servers.is_empty()
    }

    /// The project its servers are of, where it has any.
    pub fn lsp_root(&self) -> Root {
        self.servers.first()?.1.clone()
    }

    /// Whether this server is one this document was announced to.
    pub fn is_served_by(&self, by: &Key) -> bool {
        self.servers.contains(by)
    }

    /// A server does not have this document any more, and what it said about it
    /// goes. Whether it had.
    pub fn unannounced(&mut self, by: &Key) -> bool {
        let had = self.is_served_by(by);
        self.servers.retain(|server| server != by);
        if had {
            self.diagnosed.retain(|(server, _), _| *server != by.0);
            if let Some(items) = self.diagnostics.get().filter(|items| items.iter().any(|item| item.by == by.0)) {
                let rest: Vec<Diagnostic> = items.iter().filter(|item| item.by != by.0).cloned().collect();
                self.diagnostics.accept(self.version, rest.into());
            }
        }
        if self.servers.is_empty() {
            self.forget_diagnostics();
        }
        had
    }

    /// Take this document off one of the servers it was announced to.
    pub fn leave(&mut self, by: &Key, w: &crate::workers::Workers) {
        if self.unannounced(by)
            && let Some(path) = self.path.clone()
        {
            w.lsp.did_close(path, by.clone());
        }
    }

    /// Take this document off the servers it was announced to, along with what
    /// they said about it.
    pub fn withdraw(&mut self, w: &crate::workers::Workers) {
        self.withdraw_embedded(w);
        for by in self.servers.clone() {
            self.leave(&by, w);
        }
    }

    /// Whether text in this language could only be a block of code in this file.
    pub fn hosts(&self, language: Language) -> bool {
        crate::syntax::embed::is_host(self.spoken()) && language != self.spoken()
    }

    /// Whether a server has the text as it is here, all of it or a block.
    pub fn is_told(&self) -> bool {
        self.lsp_open() || self.embedded.is_some()
    }

    /// What the block of code asked about is called at its server: a file beside
    /// this one, of its own language, that is nowhere on the disk.
    pub fn embedded_path(&self) -> Option<std::path::PathBuf> {
        let mut name = self.path.clone()?.into_os_string();
        name.push(".");
        name.push(self.embedded.as_ref()?.language.extension());
        Some(name.into())
    }

    /// Tell a server of the block of code about to be asked about, as it is now.
    /// Whether it had to be announced.
    pub fn tell_embedded(&mut self, block: crate::syntax::embed::Block, by: Key, w: &crate::workers::Workers) -> bool {
        let crate::syntax::embed::Block { language, lines, beside } = block;
        if self.embedded.as_ref().is_some_and(|told| told.language != language || told.by != by) {
            self.withdraw_embedded(w);
        }
        let before = self.embedded.take();
        let same = before.as_ref().is_some_and(|told| told.version == self.version && told.lines == lines);
        let sent = before.as_ref().map_or(0, |told| told.sent) + u64::from(!same);
        // Blank lines for what is above, so that a place is the same in both.
        let text = (!same).then(|| {
            let mut told: Vec<_> = beside.iter().chain([&lines]).collect();
            told.sort_by_key(|lines| lines.start);
            let (mut text, mut at) = (String::new(), 0);
            for lines in told {
                // One being typed does not run on into the next.
                if at > 0 {
                    text.push(';');
                }
                text.extend(std::iter::repeat_n('\n', lines.start - at));
                let to = self.text.line_to_char(lines.end.min(self.text.len_lines()));
                text.extend(self.text.slice(self.text.line_to_char(lines.start)..to).chunks());
                at = lines.end;
            }
            Rope::from_str(&text)
        });
        self.embedded = Some(Embedded { language, by: by.clone(), lines, beside, version: self.version, sent });
        if let (Some(text), Some(path)) = (text, self.embedded_path()) {
            match before.is_some() {
                true => w.lsp.did_change(path, by, sent, text, None),
                false => w.lsp.did_open(by, path, language, sent, text),
            }
        }
        before.is_none()
    }

    pub fn withdraw_embedded(&mut self, w: &crate::workers::Workers) {
        let path = self.embedded_path();
        if let (Some(path), Some(told)) = (path, self.embedded.take()) {
            w.lsp.did_close(path, told.by);
        }
    }

    /// What was said about this file goes with whoever said it. Nothing said,
    /// which is not "no errors".
    pub fn forget_diagnostics(&mut self) {
        self.diagnosed.clear();
        self.diagnostics.clear();
    }

    /// The first line any edit since `version` changed: everything above it is
    /// the text it was then, at the same line numbers. `usize::MAX` when
    /// nothing has changed, and `None` when the record does not reach back
    /// that far or the text changed some way other than an edit — which is
    /// the answer "assume all of it".
    pub fn changed_since(&self, version: u64) -> Option<usize> {
        let mut from = usize::MAX;
        let mut want = self.version;
        for &(at, line) in self.changes.iter().rev() {
            if want == version {
                break;
            }
            if at != want {
                return None;
            }
            from = from.min(line);
            want -= 1;
        }
        (want == version).then_some(from)
    }

    /// Character range of a line, excluding its trailing newline.
    pub fn line_range(&self, line: usize) -> (usize, usize) {
        if line >= self.text.len_lines() {
            let e = self.text.len_chars();
            return (e, e);
        }
        let start = self.text.line_to_char(line);
        (start, start + content_len(self.text.line(line)))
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
        // An outline's every row is its symbol, from the name's indent on.
        if let Some(outline) = &self.outline {
            let row = self.text.char_to_line(at.min(self.len_chars()));
            outline.symbols.get(row)?;
            let (start, end) = self.line_range(row);
            let indent = self.text.slice(start..end).chars().take_while(|c| *c == ' ').count();
            return Some((start + indent, end, LinkTarget::Symbol(row)));
        }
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

    /// All the text that decides what [`Self::links_in`] says of `from..to`.
    pub fn links_read(&self, from: usize, to: usize) -> (usize, usize) {
        let (start, end) = self.line_range(self.text.char_to_line(from));
        (start.max(from.saturating_sub(MAX_LINK)), end.min(to + MAX_LINK))
    }

    /// Every link touching `from..to`, a stretch of one line, in order. It
    /// costs that stretch, however long the line is.
    pub fn links_in(&self, from: usize, to: usize) -> Vec<(usize, usize, LinkTarget)> {
        let mut links: Vec<(usize, usize, LinkTarget)> = Vec::new();
        // An outline's rows are symbols, all of them.
        if self.outline.is_some() || from >= to {
            return links;
        }
        let line = self.text.char_to_line(from);
        let start = self.text.line_to_char(line);
        let recorded = self.recorded_links_on(line);
        let mut told = recorded
            .iter()
            .filter(|link| start + link.end as usize > from && start + (link.start as usize) < to)
            .map(|link| from.max(start + link.start as usize))
            .peekable();
        // Every link the text spells has one of these in it.
        let hints = self.text.slice(from..to).chars().enumerate().filter(|(_, c)| matches!(c, '/' | '\\' | '.' | ':' | '~' | '#'));
        let mut add = |at: usize| {
            if links.last().is_none_or(|(_, end, _)| at >= *end)
                && let Some(link) = self.link_at(at)
                && links.last().is_none_or(|(_, end, _)| link.0 >= *end)
            {
                links.push(link);
            }
        };
        for (offset, _) in hints {
            while let Some(at) = told.next_if(|at| *at <= from + offset) {
                add(at);
            }
            add(from + offset);
        }
        told.for_each(add);
        links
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
    ///
    /// Where the text says none by itself, one a server says is there.
    pub fn color_at(&self, at: usize, fresh: bool) -> Option<Swatch> {
        let at = at.min(self.len_chars());
        let read = self.read_color(at, fresh);
        if read.is_some_and(|swatch| swatch.pickable()) {
            return read;
        }
        let told = || {
            let tint = self.tints_on(at, at + 1).first().filter(|tint| tint.end <= self.len_chars())?;
            let text = self.text.slice(tint.start..tint.end).to_string();
            let read = crate::syntax::color::parse(&text).filter(|value| value.rgba == tint.rgba);
            let notation = read.map(|value| value.notation).filter(|notation| *notation != crate::syntax::color::Notation::Other);
            Some(Swatch { tint: *tint, notation })
        };
        told().or(read)
    }

    fn read_color(&self, at: usize, fresh: bool) -> Option<Swatch> {
        let line = self.text.char_to_line(at);
        let map = match fresh {
            true => self.highlights.fresh_on(line, self.version)?,
            false => self.highlights.on(line)?,
        };
        let start = self.text.line_to_char(line);
        map.colors_on(line)
            .iter()
            .map(|c| Swatch {
                tint: Tint { start: start + c.start as usize, end: start + c.end as usize, rgba: c.value.rgba },
                notation: Some(c.value.notation),
            })
            .find(|swatch| at >= swatch.tint.start && at < swatch.tint.end)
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
        // Nothing but separators is a comment's marker or a division, however
        // surely `/` is there.
        let named = !spec.text.chars().all(|c| matches!(c, '/' | '\\'))
            && (spec.text.contains('/')
            || spec.text.contains('\\')
            || spec.text.starts_with('~')
            || spec.line.is_some()
            || matches!(spec.text.rsplit_once('.'), Some((head, ext))
                if !head.is_empty()
                    && (1..=8).contains(&ext.chars().count())
                    && ext.chars().all(|c| c.is_ascii_alphanumeric())));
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
            !c.is_whitespace() && !c.is_control() && !"<>\"'`{}|\\^[]".contains(c)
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
        // whole run. Past one that ends short of here there may be another.
        let mut from = 0;
        loop {
            let rest = &run[from..];
            let scheme = rest.find("://").map(|colon| {
                let is_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
                rest[..colon].trim_end_matches(is_scheme).len()..colon
            });
            // `www.example.com` is what everybody means by a link, written
            // without the part nobody types any more.
            let bare = rest.find("www.").filter(|www| scheme.as_ref().is_none_or(|scheme| *www < scheme.start));
            let (begin, before) = match (bare, scheme) {
                (Some(www), _) => (www, "https://"),
                (None, Some(scheme)) if scheme.is_empty() => {
                    from += scheme.end + "://".len();
                    continue;
                }
                (None, Some(scheme)) => (scheme.start, ""),
                (None, None) => return None,
            };
            let url = own_brackets(&rest[begin..]);
            // Prose puts punctuation after a link; the link does not include it.
            let url = url.trim_end_matches(|c| ".,;:!?'\"(".contains(c));
            let first = start + run[..from + begin].chars().count();
            let last = first + url.chars().count();
            if at < first {
                return None;
            }
            if at < last {
                return Some((first, last, format!("{before}{url}")));
            }
            // Never empty: a scheme or a `www.` is still in it.
            from += begin + url.len().max(1);
        }
    }

    /// The runs on one line that carry a URL of their own, as a contiguous
    /// slice: they are sorted by line, so a row's are found by binary search
    /// rather than by a walk of the whole document's.
    fn recorded_links_on(&self, line: usize) -> &[crate::syntax::Link] {
        let lo = self.links.partition_point(|l| l.line < line);
        let hi = self.links[lo..].partition_point(|l| l.line == line);
        &self.links[lo..lo + hi]
    }

    /// Apply a run of edits, each true once the ones before it have landed.
    ///
    /// A run that touches lines all over the file — its indentation, its line
    /// endings, a caret on every match — is one pass over the text rather than
    /// a splice of the rope each: one version, and one change for the server.
    pub fn apply_edits(&mut self, edits: &[Edit]) {
        /// What a splice costs, in bytes of text copied. Measured.
        const SPLICE: usize = 1024;
        let worth = edits.len() > 64 && edits.len().saturating_mul(SPLICE) >= self.text.len_bytes();
        match worth.then(|| Splices::of(edits, self.text.len_chars())).flatten() {
            Some(splices) => self.rebuild(edits, &splices),
            None => edits.iter().for_each(|edit| self.apply_edit(edit)),
        }
    }

    /// One change on its way to the server, which is about to make the next
    /// version, and where it moves the places after it.
    fn changed(&mut self, change: Change, shift: Shift) {
        self.shifts.push_back((self.version + 1, shift));
        if self.shifts.len() > CHANGES_KEPT {
            self.shifts.pop_front();
        }
        self.lsp_changes.push(change);
    }

    /// What the server says about `version`, brought up to the text on screen:
    /// it answers a pause behind the typing, and a line added since would leave
    /// every mark under it a line too high.
    ///
    /// Beside what it said the other way and what the others did, which has
    /// moved with the text since and is not said again.
    pub fn accept_diagnostics(&mut self, by: &ServerId, version: u64, said: Channel, items: Vec<Diagnostic>) {
        let last = self.diagnosed.entry((by.clone(), said)).or_insert(version);
        if *last > version {
            return;
        }
        *last = version;
        let mut items = Diagnostics::from(items);
        let since = self.shifts.iter().filter(|(at, _)| *at > version);
        // All of them or none: one missing is a place nobody can work out.
        if version < self.version && since.clone().count() as u64 == self.version - version {
            since.for_each(|(_, shift)| items.shift(shift));
        }
        let kept = self.diagnostics.get().into_iter().flat_map(|held| held.iter()).filter(|item| (&item.by, item.said) != (by, said));
        let mut all: Vec<Diagnostic> =
            items.items.into_iter().map(|item| Diagnostic { said, by: by.clone(), ..item }).chain(kept.cloned()).collect();
        all.sort_by_key(|item| (item.line, item.start_u16, item.severity));
        // Told apart by server and channel already, and never behind what is held.
        self.diagnostics.accept(self.version, all.into());
    }

    fn rebuild(&mut self, edits: &[Edit], splices: &Splices) {
        let (Some(first), Some(last)) = (splices.at.first(), splices.at.last()) else { return };
        let (old_end, new_end) = (last.old + last.removed, last.new + last.inserted);
        let asked = (self.lsp_position(first.old), self.lsp_position(old_end));
        let was = self.text.clone();
        let mut out = ropey::RopeBuilder::new();
        let mut done = 0;
        for at in &splices.at {
            was.slice(done..at.old).chunks().for_each(|chunk| out.append(chunk));
            out.append(&edits[at.edit].inserted);
            done = at.old + at.removed;
        }
        was.slice(done..).chunks().for_each(|chunk| out.append(chunk));
        self.text = out.finish();

        // From the character before, which may be a CR the first of them joins
        // to its LF, or parts from it.
        let from = first.old.saturating_sub(1);
        if self.lsp_open() {
            let ((line, start_u16), (end_line, end_u16)) = asked;
            let text = self.text.slice(first.new..new_end).to_string();
            let change = Change { line, start_u16, end_line, end_u16, text };
            let shift = Shift::of(&change);
            self.changed(change, shift);
            // Each mark by the edits around it, which are one change to the server.
            if let Some(items) = self.diagnostics.get_mut() {
                let text = &self.text;
                items.carry(|(line, column), starts| lsp_of_char(text, splices.map(char_of_lsp(&was, line, column), starts)));
            }
        }
        if let Some(items) = self.corrections.get_mut() {
            let text = &self.text;
            items.retain_mut(|item| {
                let start = char_of_lsp(&was, item.line, item.start_u16);
                let end = char_of_lsp(&was, item.end_line, item.end_u16);
                (item.line, item.start_u16) = lsp_of_char(text, splices.map(start, true));
                (item.end_line, item.end_u16) = lsp_of_char(text, splices.map(end, false));
                !splices.reach_into(start, end)
            });
        }
        let line = was.char_to_line(from);
        // Rewritten all over: the server is asked again soon enough.
        self.blocks.clear();
        self.tints.clear();
        self.version += 1;
        self.changes.push_back((self.version, line));
        if self.changes.len() > CHANGES_KEPT {
            self.changes.pop_front();
        }
        self.lsp_dirty = true;
        self.dirty.edited(line, was.char_to_line(old_end) - line, self.text.char_to_line(new_end) - line);
        self.against.shift(line, was.char_to_line(old_end) - line, self.text.char_to_line(new_end) - line);

        // Each where it was when its turn came: under the ones above it, which
        // have landed or have not.
        let lines = |text: &Rope, from: usize, len: usize| text.char_to_line(from + len) - text.char_to_line(from);
        let mut gained = 0;
        let mut touch = |touched: &mut Touched, at: &Splice| {
            if *touched == Touched::All {
                return;
            }
            let line = match splices.down {
                true => self.text.char_to_line(at.new),
                false => was.char_to_line(at.old),
            };
            let (now, before) = (lines(&self.text, at.new, at.inserted), lines(&was, at.old, at.removed));
            gained += now as isize - before as isize;
            touched.edited(line, now, now as isize - before as isize);
        };
        match splices.down {
            true => splices.at.iter().for_each(|at| touch(&mut self.touched, at)),
            false => splices.at.iter().rev().for_each(|at| touch(&mut self.touched, at)),
        }
        // A CR and an LF met or parted between two of them: nobody can say
        // which lines those were, so all of them are looked at.
        if gained != self.text.len_lines() as isize - was.len_lines() as isize {
            self.touched = Touched::All;
        }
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

        // A splice that joins or parts a CR and its LF makes or unmakes the
        // break before it, so it is counted from the line the CR is on.
        let feed = |at: usize| self.text.get_char(at) == Some('\n');
        let joins = feed(start) || feed(old_end) || edit.inserted.starts_with('\n');
        let from = match start.checked_sub(1) {
            Some(before) if joins && self.text.char(before) == '\r' => before,
            _ => start,
        };
        let line = self.text.char_to_line(from);

        // Where this splice is, said in the coordinates the server has, while
        // the text it is about is still here to be asked. Only for a file the
        // server has been told about: a scratch buffer recording changes
        // nobody will ever be sent is a growing list for nothing.
        let is_corrected = self.corrections.get().is_some_and(|items| !items.is_empty());
        if self.lsp_open() || is_corrected {
            let (start_line, start_u16) = self.lsp_position(start);
            let (end_line, end_u16) = self.lsp_position(old_end);
            let change = Change {
                line: start_line,
                start_u16,
                end_line,
                end_u16,
                text: edit.inserted.clone(),
            };
            let shift = Shift::of(&change);
            if self.lsp_open() {
                self.changed(change, shift);
                if let Some(items) = self.diagnostics.get_mut() {
                    items.shift(&shift);
                }
            }
            if let Some(items) = self.corrections.get_mut() {
                items.retain_mut(|item| item.shift(&shift));
            }
        }

        // Asked of the rope, whose lines these are, before and after.
        let was = self.text.char_to_line(old_end) - line;
        if old_end > start {
            self.text.remove(start..old_end);
        }
        if !edit.inserted.is_empty() {
            self.text.insert(start, &edit.inserted);
        }

        self.version += 1;
        self.changes.push_back((self.version, line));
        if self.changes.len() > CHANGES_KEPT {
            self.changes.pop_front();
        }
        self.lsp_dirty = true;
        let now = self.text.char_to_line(start + edit.inserted.chars().count()) - line;
        self.dirty.edited(line, was, now);
        self.touched.edited(line, now, now as isize - was as isize);
        self.against.shift(line, was, now);
        self.move_blocks(line, was, now);
        self.move_tints(start, old_end, edit.inserted.chars().count());
    }

    /// Carry the blocks along with a splice from `line` that took `was` line
    /// breaks away and put `now` in. Typing within a line moves none of them.
    fn move_blocks(&mut self, line: usize, was: usize, now: usize) {
        if was == now {
            return;
        }
        let map = |at: usize| match at {
            at if at <= line => at,
            at if at > line + was => at - was + now,
            _ => line,
        };
        self.blocks.retain_mut(|(head, end)| {
            let kept = *head <= line || *head > line + was;
            (*head, *end) = (map(*head), map(*end));
            kept && end > head
        });
    }

    /// The same for the colours, of which one that was typed in is let go of:
    /// it is another colour now, or none.
    fn move_tints(&mut self, start: usize, end: usize, inserted: usize) {
        let first = self.tints.partition_point(|tint| tint.end < start);
        let past = first + self.tints[first..].partition_point(|tint| tint.start <= end);
        self.tints.drain(first..past);
        for tint in &mut self.tints[first..] {
            tint.start = tint.start - (end - start) + inserted;
            tint.end = tint.end - (end - start) + inserted;
        }
    }

    /// Whether a block starts on a line whatever its indentation: a server says
    /// so, or its scopes do.
    pub fn heads_block(&self, line: usize) -> bool {
        self.blocks.binary_search_by_key(&line, |(head, _)| *head).is_ok() || self.opens_by_scope(line)
    }

    /// What comments are written with on `line`: what its own language says where
    /// the colours have reached, what the file's says elsewhere, and before any
    /// of that has arrived what is known of the language by its name.
    pub fn comments_on(&self, line: usize) -> std::borrow::Cow<'_, crate::syntax::Comments> {
        use std::borrow::Cow;
        if let Some(own) = self.highlights.on(line).and_then(|map| map.comments_on(line)) {
            return Cow::Borrowed(own);
        }
        match self.syntax_rules.as_deref() {
            Some(rules) if !rules.comments.is_none() => Cow::Borrowed(&rules.comments),
            _ => Cow::Owned(crate::syntax::Comments { line: self.language.line_comment().map(str::to_string).into_iter().collect(), ..Default::default() }),
        }
    }

    /// Whether a character is of a string or a comment, or of the code around
    /// them, where the colours have reached.
    pub fn place_of(&self, at: usize) -> Option<super::brackets::Place> {
        let line = self.text.try_char_to_line(at).ok()?;
        self.highlights.on(line)?.place_of(line, at - self.text.line_to_char(line))
    }

    /// Whether a character is of a string, or of code in one, where the colours
    /// have reached.
    pub fn is_in_string(&self, at: usize) -> bool {
        let line = self.text.char_to_line(at);
        self.highlights.on(line).is_some_and(|map| map.is_in_string(line, at - self.text.line_to_char(line)))
    }

    /// Where the block a server says starts on `line` ends: the outermost of them.
    pub fn block_at(&self, line: usize) -> Option<usize> {
        let first = self.blocks.partition_point(|(head, _)| *head < line);
        self.blocks[first..].iter().take_while(|(head, _)| *head == line).map(|(_, end)| *end).max()
    }

    pub fn opens_by_scope(&self, line: usize) -> bool {
        self.highlights.on(line).is_some_and(|map| map.heads.binary_search(&line).is_ok())
    }

    /// The innermost block a line is in or heads. Reads every block starting
    /// above it, which is for a command and not for a frame.
    pub fn block_around(&self, line: usize) -> Option<(usize, usize)> {
        let past = self.blocks.partition_point(|(head, _)| *head <= line);
        self.blocks[..past].iter().rfind(|(_, end)| *end >= line).copied()
    }

    /// The innermost block that starts above `line` and holds it.
    pub fn block_over(&self, line: usize) -> Option<(usize, usize)> {
        let above = self.blocks.partition_point(|(head, _)| *head < line);
        self.blocks[..above].iter().rfind(|(_, end)| *end >= line).copied()
    }

    /// The colours that reach into `from..to`.
    pub fn tints_on(&self, from: usize, to: usize) -> &[Tint] {
        let first = self.tints.partition_point(|tint| tint.end <= from);
        let last = self.tints.partition_point(|tint| tint.start < to);
        &self.tints[first..last.max(first)]
    }

}

/// A run of edits as places in one text and in the other, top to bottom.
struct Splices {
    at: Vec<Splice>,
    /// Whether the edits came in that order, rather than from the bottom up.
    down: bool,
}

struct Splice {
    /// Which edit it is.
    edit: usize,
    old: usize,
    removed: usize,
    new: usize,
    inserted: usize,
}

impl Splices {
    /// `None` for a run in no order, or one that works on its own result.
    fn of(edits: &[Edit], len: usize) -> Option<Splices> {
        let sizes = edits.iter().map(|e| (e.removed.chars().count(), e.inserted.chars().count()));
        let mut at: Vec<Splice> = edits
            .iter()
            .zip(sizes)
            .enumerate()
            .map(|(edit, (e, (removed, inserted)))| Splice { edit, old: e.start, removed, new: e.start, inserted })
            .collect();
        let down = at.first()?.old <= at.last()?.old;
        if !down {
            at.reverse();
        }
        // One of the two is known: where it starts in the text it was made for.
        let mut shift = 0isize;
        for splice in &mut at {
            match down {
                true => splice.old = splice.old.checked_add_signed(-shift)?,
                false => splice.new = splice.new.checked_add_signed(shift)?,
            }
            shift += splice.inserted as isize - splice.removed as isize;
        }
        let apart = at.windows(2).all(|two| two[0].old + two[0].removed <= two[1].old);
        // In an order of their own, or two at one place, which land reversed.
        let ordered = down || at.windows(2).all(|two| two[0].old < two[1].old);
        let inside = at.last().is_some_and(|last| last.old + last.removed <= len);
        (apart && ordered && inside).then_some(Splices { at, down })
    }

    /// Whether any changes what is between two places of the old text.
    fn reach_into(&self, start: usize, end: usize) -> bool {
        let next = self.at.partition_point(|splice| splice.old + splice.removed <= start);
        self.at.get(next).is_some_and(|splice| splice.old < end)
    }

    /// Where a place in the old text is in the new, as `Shift::map` has it.
    fn map(&self, pos: usize, pushed: bool) -> usize {
        let past = self.at.partition_point(|splice| splice.old < pos || (pushed && splice.old == pos));
        let Some(last) = past.checked_sub(1).map(|last| &self.at[last]) else { return pos };
        match pos.checked_sub(last.old + last.removed) {
            Some(after) => last.new + last.inserted + after,
            None => last.new,
        }
    }
}

/// A block of code of another language as its server was last told of it: one at
/// a time, and only when something is asked of it.
#[derive(Debug)]
pub struct Embedded {
    pub language: Language,
    pub by: Key,
    pub lines: std::ops::Range<usize>,
    /// The others it was told of with it.
    beside: Vec<std::ops::Range<usize>>,
    /// The version of the document it was read from.
    version: u64,
    /// How many times it was sent, which is its version at the server.
    sent: u64,
}

impl Embedded {
    /// A change to the block. An import goes at the top of a file, which is
    /// here the top of the block.
    pub fn within(&self, (span, mut text): (crate::workers::lsp::Span, String)) -> (crate::workers::lsp::Span, String) {
        let hold = |line: usize, character: usize| match line {
            line if self.beside.iter().any(|lines| lines.contains(&line)) => (line, character),
            line if line < self.lines.start => (self.lines.start, 0),
            line if line >= self.lines.end => (self.lines.end, 0),
            _ => (line, character),
        };
        let (line, character) = hold(span.line, span.character);
        let (end_line, end_character) = hold(span.end_line, span.end_character);
        // Written over one of the blank lines above, whose end it was to have.
        if (end_line, end_character) == (self.lines.start, 0) && end_line > span.end_line && !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        (crate::workers::lsp::Span { line, character, end_line, end_character }, text)
    }
}

/// How many versions `Document::changed_since` can see back: a frame's worth
/// of typing and then some, since what reads it asks every frame.
const CHANGES_KEPT: usize = 64;

/// How many characters of a line come before its terminator.
pub fn content_len(line: ropey::RopeSlice) -> usize {
    let len = line.len_chars();
    let mut chars = line.chars_at(len);
    match chars.prev() {
        Some('\n') => len - 1 - usize::from(chars.prev() == Some('\r')),
        // The one a file from an old Mac ends its lines with.
        Some('\r') => len - 1,
        _ => len,
    }
}

#[cfg(test)]
mod tests {

    /// Many edits at once leave the document as they do one after another.
    #[test]
    fn a_break_at_the_end_of_what_is_read_is_whole() {
        for before in 4090..4100 {
            let text = Rope::from_str(&format!("{}\r\nb", "a".repeat(before)));
            let read = LineEnding::detect(&text);
            assert!(read == Some(LineEnding::Crlf) || before >= 4096, "{before}: {read:?}");
        }
    }

    #[test]
    fn a_run_of_edits_in_one_pass_is_the_run() {
        let mut roll = crate::testing::dice(17);
        let mut passes = 0;
        for round in 0..400 {
            // With and without the breaks that are two characters.
            let letters = ["a", " ", "\n", "é", "\u{1f600}", "\r\n", "\r"];
            let letters = &letters[..if round % 2 == 0 { 5 } else { 7 }];
            let mut text = |n: usize| -> String { (0..n).map(|_| letters[roll(letters.len())]).collect() };
            let was = Rope::from_str(&text(600));
            let words: Vec<String> = (0..150).map(|n| text(n % 4)).collect();
            let (mut at, mut spans) = (0, Vec::new());
            for word in &words {
                let start = at + roll(6);
                let end = start + roll(4);
                if end > was.len_chars() {
                    break;
                }
                spans.push((start, end, word));
                at = end + 1;
            }
            let down = roll(2) == 0;
            let mut shift = 0isize;
            let mut edits: Vec<Edit> = spans
                .iter()
                .map(|(start, end, word)| {
                    let at = start.saturating_add_signed(if down { shift } else { 0 });
                    shift += word.chars().count() as isize - (end - start) as isize;
                    Edit { start: at, removed: was.slice(*start..*end).to_string(), inserted: word.to_string() }
                })
                .collect();
            if !down {
                edits.reverse();
            }
            let new = |saved: bool| {
                let mut doc = Document::new(None, was.clone());
                doc.told();
                doc.dirty = crate::workers::highlight::Dirty::CLEAN;
                if saved {
                    doc.touched.saved();
                }
                doc
            };
            let (mut one, mut each) = (new(true), new(true));
            one.apply_edits(&edits);
            edits.iter().for_each(|edit| each.apply_edit(edit));
            assert_eq!(one.text, each.text);
            let landed = one.version - new(true).version;
            passes += usize::from(landed == 1 && edits.len() > 64);
            if round % 2 == 0 {
                assert_eq!(one.touched, each.touched, "{edits:?}");
                assert_eq!(one.dirty.delta, each.dirty.delta);
            }
            assert!(one.dirty.from <= each.dirty.from && one.dirty.to >= each.dirty.to);
            // What the server is told turns the old text into the new one.
            let mut told = Document::new(None, was.clone());
            for change in &one.lsp_changes {
                let start = told.char_of_lsp(change.line, change.start_u16);
                let end = told.char_of_lsp(change.end_line, change.end_u16);
                let removed = told.text.slice(start..end).to_string();
                told.apply_edit(&Edit { start, removed, inserted: change.text.clone() });
            }
            assert_eq!(told.text, each.text);
            assert_eq!(one.lsp_changes.len() as u64, landed);
        }
        assert!(passes > 100, "{passes}");
    }

    /// A server's edits as runs: past the end of a line is its end, a CR and its
    /// LF are never parted, and what goes in where something is replaced goes
    /// before it.
    #[test]
    fn a_servers_edits_are_placed() {
        let span = |line, character, end_line, end_character| crate::workers::lsp::Span { line, character, end_line, end_character };
        let text = Rope::from_str("ab\r\ncd\r\n");
        let edits = [(span(0, 1, 0, 3), "X".to_string()), (span(0, 1, 0, 1), "n\n".to_string())];
        let runs = placed(&text, LineEnding::Crlf, &edits).unwrap();
        assert_eq!(runs, [(1, 1, "n\r\n".to_string()), (1, 2, "X".to_string())]);
        let twice = [(span(0, 0, 0, 2), "X".to_string()), (span(0, 1, 1, 0), String::new())];
        assert!(placed(&text, LineEnding::Crlf, &twice).is_none());
        // The mark a file begins with stays what it begins with.
        let marked = Rope::from_str("\u{feff}using B;\n");
        let top = [(span(0, 0, 0, 0), "using A;\n".to_string())];
        assert_eq!(placed(&marked, LineEnding::Lf, &top).unwrap(), [(1, 1, "using A;\n".to_string())]);
        let whole = [(span(0, 0, 1, 0), "\u{feff}using A;\n".to_string())];
        assert_eq!(placed(&marked, LineEnding::Lf, &whole).unwrap()[0].0, 0, "said again, it is not there twice");
    }

    /// A lone CR ends a line, in the text and for the marks under it.
    #[test]
    fn a_mark_moves_past_a_lone_cr() {
        let change = |text: &str| Change { line: 0, start_u16: 0, end_line: 0, end_u16: 0, text: text.into() };
        for (text, moved) in [("a\rb", (1, 1)), ("a\r\nbc", (1, 2)), ("a\r\r", (2, 0)), ("ab", (0, 2))] {
            assert_eq!(Shift::of(&change(text)).new_end, moved, "{text:?}");
        }
    }

    /// The two ends two texts share, against comparing every character.
    #[test]
    fn a_reload_finds_the_ends_the_texts_share() {
        let mut roll = crate::testing::dice(11);
        let letters: Vec<char> = "ab\n\u{e9}\u{e8}\u{1f600}".chars().collect();
        for round in 0..300 {
            let long = if round % 5 == 0 { 9000 } else { 12 };
            let old: Vec<char> = (0..long).map(|_| letters[roll(letters.len())]).collect();
            let mut new = old.clone();
            let at = roll(long);
            let end = (at + roll(4)).min(long);
            let put: Vec<char> = (0..roll(4)).map(|_| letters[roll(letters.len())]).collect();
            new.splice(at..end, put);
            let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let room = old.len().min(new.len()) - head;
            let tail = old.iter().rev().zip(new.iter().rev()).take_while(|(a, b)| a == b).count().min(room);
            let rope = |chars: &[char]| Rope::from_str(&chars.iter().collect::<String>());
            let reload = Reload::new(&rope(&old), &rope(&new));
            assert_eq!((reload.head, reload.tail), (head, tail), "{old:?} {new:?}");
            assert_eq!(reload.unchanged(), old == new);
        }
        assert!(Reload::new(&Rope::new(), &Rope::new()).unchanged());
    }

    /// What changed since a version is the first line any edit since then
    /// touched; nothing changed is the end of the text; and a version made by
    /// anything but an edit is a gap nothing is promised across.
    #[test]
    fn the_first_changed_line_since_a_version() {
        let mut d = Document::new(None, Rope::from_str("a\nb\nc\nd\n"));
        let start = d.version;
        assert_eq!(d.changed_since(start), Some(usize::MAX));
        let at = |d: &Document, line: usize| d.line_range(line).0;
        d.apply_edit(&Edit { start: at(&d, 2), removed: String::new(), inserted: "x".into() });
        d.apply_edit(&Edit { start: at(&d, 1), removed: String::new(), inserted: "y".into() });
        assert_eq!(d.changed_since(start), Some(1));
        assert_eq!(d.changed_since(start + 1), Some(1));
        assert_eq!(d.changed_since(d.version), Some(usize::MAX));
        // A version bumped some other way, as a reload does.
        d.version += 1;
        d.apply_edit(&Edit { start: at(&d, 3), removed: String::new(), inserted: "z".into() });
        assert_eq!(d.changed_since(d.version - 1), Some(3));
        assert_eq!(d.changed_since(start), None);
        assert_eq!(d.changed_since(d.version - 2), None);
    }


    /// A mark stays on the text it is about while the server catches up, and an
    /// answer about text a line shorter lands a line lower.
    #[test]
    fn marks_follow_the_text_they_are_about() {
        let mark = |line, from, to| Diagnostic {
            by: Default::default(),
            said: Default::default(),
            line,
            start_u16: from,
            end_line: line,
            end_u16: to,
            severity: Severity::Error,
            message: String::new(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        let mut d = Document::new(Some("/tmp/marks.rs".into()), Rope::from_str("one\ntwo bad\nbad\n"));
        d.told();
        let asked = d.version;
        let said = vec![mark(1, 4, 7), mark(2, 0, 3)];
        d.accept_diagnostics(&"said".into(), asked, Channel::Pushed, said.clone());
        let at = |d: &Document| -> Vec<_> {
            d.diagnostics.get().unwrap().iter().map(|m| (m.line, m.start_u16, m.end_line, m.end_u16)).collect()
        };
        // A line above, then two letters before the first of them on its line.
        d.apply_edit(&Edit { start: 0, removed: String::new(), inserted: "zero\n".into() });
        d.apply_edit(&Edit { start: 9, removed: String::new(), inserted: "a𝄞".into() });
        let now = vec![(2, 7, 2, 10), (3, 0, 3, 3)];
        assert_eq!(at(&d), now);
        d.accept_diagnostics(&"said".into(), asked, Channel::Pushed, said);
        assert_eq!(at(&d), now, "the same of an answer that comes late");
        // What is said the other way is beside it, moves none of it, and is not
        // what a push from before it is measured against.
        d.accept_diagnostics(&"said".into(), d.version, Channel::Pulled, vec![mark(0, 0, 1)]);
        assert_eq!(at(&d), [vec![(0, 0, 0, 1)], now.clone()].concat());
        d.accept_diagnostics(&"said".into(), asked + 1, Channel::Pushed, Vec::new());
        assert_eq!(at(&d), [(0, 0, 0, 1)]);
        d.accept_diagnostics(&"said".into(), asked, Channel::Pushed, vec![mark(1, 4, 7)]);
        assert_eq!(at(&d), [(0, 0, 0, 1)], "older than the last push");
        d.accept_diagnostics(&"said".into(), d.version, Channel::Pulled, Vec::new());
        d.accept_diagnostics(&"said".into(), asked + 1, Channel::Pushed, vec![mark(2, 4, 7), mark(3, 0, 3)]);
        assert_eq!(at(&d), now);
        // Typed on at the end of one, it does not grow; deleted, it is a point.
        d.apply_edit(&Edit { start: 18, removed: String::new(), inserted: "x".into() });
        assert_eq!(at(&d)[0], (2, 7, 2, 10));
        d.apply_edit(&Edit { start: 15, removed: "badx".into(), inserted: String::new() });
        assert_eq!(at(&d)[0], (2, 7, 2, 7));
    }

    /// A suggestion is for the words it was made about, wherever they are now,
    /// and there is none once they are others.
    #[test]
    fn a_correction_follows_its_words_or_goes() {
        let mark = |start_u16| Correction {
            line: 1,
            start_u16,
            end_line: 1,
            end_u16: start_u16 + 4,
            message: String::new(),
            short: String::new(),
            replacements: Vec::new(),
            rule: String::new(),
            category: String::new(),
            misspelling: true,
            text: String::new(),
            language: String::new(),
        };
        let texts = |doc: &Document| -> Vec<String> {
            let items = doc.corrections.get().unwrap();
            items.iter().map(|item| { let (from, to) = doc.correction_range(item); doc.text.slice(from..to).to_string() }).collect()
        };
        let edit = |start, removed: &str, inserted: &str| Edit { start, removed: removed.into(), inserted: inserted.into() };
        // "a ripe paer\nthe grene paer\n", with the words of the second line marked.
        for (edits, left) in [
            (vec![edit(0, "", "\n𝄞 ")], vec!["gren", "paer"]),
            (vec![edit(12, "", "all ")], vec!["gren", "paer"]),
            (vec![edit(12, "the ", "")], vec!["gren", "paer"]),
            (vec![edit(17, "r", "R")], vec!["paer"]),
            (vec![edit(18, "", "e")], vec!["paer"]),
            (vec![edit(26, "", "s")], vec!["gren", "paer"]),
            (vec![edit(0, "a ripe paer\nthe grene paer\n", "")], vec![]),
            // In one pass: around both, and in the first.
            (vec![edit(22, "", "x "), edit(12, "", "\n"), edit(0, "a", "one")], vec!["gren", "paer"]),
            (vec![edit(22, "", "x "), edit(17, "r", "")], vec!["paer"]),
        ] {
            let mut doc = Document::new(None, Rope::from_str("a ripe paer\nthe grene paer\n"));
            doc.corrections.accept(doc.version, vec![mark(4), mark(10)]);
            assert_eq!(texts(&doc), ["gren", "paer"]);
            doc.apply_edits(&edits);
            assert_eq!(texts(&doc), left, "{edits:?}");
        }
    }

    /// Edits all over a file, made in one pass, carry each mark as they would
    /// one after another.
    #[test]
    fn marks_follow_many_edits_at_once() {
        let mark = |line| Diagnostic {
            by: Default::default(),
            said: Default::default(),
            line,
            start_u16: 1,
            end_line: line,
            end_u16: 4,
            severity: Severity::Error,
            message: String::new(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        let new = || {
            let mut doc = Document::new(None, Rope::from_str(&"\tbad\n".repeat(100)));
            doc.told();
            doc.accept_diagnostics(&"said".into(), doc.version, Channel::Pushed, (0..100).map(mark).collect());
            doc
        };
        let at = |doc: &Document| -> Vec<_> {
            doc.diagnostics.get().unwrap().iter().map(|m| (m.line, m.start_u16, m.end_line, m.end_u16)).collect()
        };
        for inserted in ["    ", "\n𝄞", ""] {
            let edits: Vec<Edit> = (0..100).rev().map(|n| Edit { start: n * 5, removed: "\t".into(), inserted: inserted.into() }).collect();
            let (mut one, mut each) = (new(), new());
            one.apply_edits(&edits);
            edits.iter().for_each(|edit| each.apply_edit(edit));
            assert!(one.version < each.version, "in one pass");
            assert_eq!(at(&one), at(&each), "{inserted:?}");
        }
    }

    /// The marks over a line are those a reading of all of them finds, before
    /// and after edits, however far each runs.
    #[test]
    fn the_marks_over_a_line_are_all_of_them() {
        let mut roll = crate::testing::dice(23);
        for round in 0..200 {
            let lines = 1 + roll(40);
            let mut said: Vec<Diagnostic> = (0..roll(30))
                .map(|_| {
                    let line = roll(lines);
                    let run = if roll(4) == 0 { roll(lines) } else { 0 };
                    Diagnostic {
                        by: Default::default(),
            said: Default::default(),
                        line,
                        start_u16: roll(4),
                        end_line: line + run,
                        end_u16: roll(4),
                        severity: Severity::Error,
                        message: String::new(),
                        source: None,
                        unused: false,
                        deprecated: false,
                        related: Vec::new(),
                        page: None,
                    }
                })
                .collect();
            said.sort_by_key(|item| (item.line, item.start_u16));
            let mut doc = Document::new(Some("/tmp/over.rs".into()), Rope::from_str(&"abcd\n".repeat(lines)));
            doc.told();
            doc.accept_diagnostics(&"said".into(), doc.version, Channel::Pushed, said);
            for _ in 0..5 {
                let place = |item: &Diagnostic| (item.line, item.start_u16, item.end_line, item.end_u16);
                let all: Vec<_> = doc.diagnostics.get().unwrap().iter().map(place).collect();
                for line in 0..doc.len_lines() + 2 {
                    let over: Vec<_> = doc.diagnostics_over(line).map(place).collect();
                    let read: Vec<_> = all.iter().copied().filter(|at| at.0 <= line && at.2 >= line).collect();
                    assert_eq!(over, read, "line {line} in round {round}");
                }
                let start = roll(doc.len_chars() + 1);
                let removed = doc.text.slice(start..(start + roll(12)).min(doc.len_chars())).to_string();
                let inserted = ["", "x", "\n", "x\ny\n"][roll(4)].to_string();
                let change = Shift::of(&Change {
                    line: doc.lsp_position(start).0,
                    start_u16: doc.lsp_position(start).1,
                    end_line: doc.lsp_position(start + removed.chars().count()).0,
                    end_u16: doc.lsp_position(start + removed.chars().count()).1,
                    text: inserted.clone(),
                });
                let moved: Vec<_> = all
                    .iter()
                    .map(|at| {
                        let from = change.map((at.0, at.1), true);
                        let to = change.map((at.2, at.3), false).max(from);
                        (from.0, from.1, to.0, to.1)
                    })
                    .collect();
                doc.apply_edit(&Edit { start, removed, inserted });
                assert_eq!(doc.diagnostics.get().unwrap().iter().map(place).collect::<Vec<_>>(), moved);
            }
        }
    }

    /// The two numbers the status bar shows are counted where the list is
    /// built, not where they are drawn: the bar used to walk every complaint
    /// in the file twice per frame for them.
    #[test]
    fn the_counts_are_built_with_the_list() {
        let at = |severity| Diagnostic {
            by: Default::default(),
            said: Default::default(),
            line: 0,
            start_u16: 0,
            end_line: 0,
            end_u16: 1,
            severity,
            message: String::new(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        let items = Diagnostics::from(vec![
            at(Severity::Error),
            at(Severity::Warning),
            at(Severity::Error),
            at(Severity::Hint),
        ]);
        assert_eq!(items.count(Severity::Error), 2);
        assert_eq!(items.count(Severity::Warning), 1);
        assert_eq!(items.count(Severity::Info), 1, "a hint is a notice");
        // And it is still the list, for everything that reads it as one.
        assert_eq!(items.len(), 4);
        assert_eq!(items[3].severity, Severity::Hint);
        assert_eq!(Diagnostics::default().count(Severity::Error), 0);
    }
    use super::*;

    /// Its own brackets are a link's, and those it was written in are not.
    #[test]
    fn a_link_keeps_the_brackets_that_are_its_own() {
        let link = |text: &str| {
            let doc = Document::new(None, Rope::from_str(text));
            let at = text[..text.find("fruit").unwrap()].chars().count();
            doc.url_at(at).map(|(_, _, url)| url)
        };
        for (text, url) in [
            ("https://a.test/fruit_(pear)", "https://a.test/fruit_(pear)"),
            ("[pears](https://a.test/fruit_(pear)) and more", "https://a.test/fruit_(pear)"),
            ("(see https://a.test/fruit)", "https://a.test/fruit"),
            ("(see https://a.test/fruit_(pear).)", "https://a.test/fruit_(pear)"),
            ("open(https://a.test/fruit), then", "https://a.test/fruit"),
            ("https://a.test/fruit(", "https://a.test/fruit"),
            ("https://a.test/(ripe)/fruit?x=(1)&y", "https://a.test/(ripe)/fruit?x=(1)&y"),
            ("<https://a.test/fruit>", "https://a.test/fruit"),
        ] {
            assert_eq!(link(text).as_deref(), Some(url), "{text}");
        }
        // What is after the bracket that closes around it is not in it.
        let doc = Document::new(None, Rope::from_str("(https://a.test)fruit"));
        assert_eq!(doc.url_at(18), None);
    }

    /// A place is where walking every edit puts it, however they were ordered.
    #[test]
    fn a_place_searched_for_is_the_place_walked_to() {
        let mut roll = crate::testing::dice(17);
        let mut searched = 0;
        for _ in 0..3000 {
            let len = 40;
            let mut spans: Vec<(usize, usize, usize)> = Vec::new();
            let mut at = roll(4);
            while at < len && spans.len() < 6 {
                let removed = roll(4);
                spans.push((at, removed, roll(4)));
                at += removed + roll(5);
            }
            // As they are applied: from the end, from the start, or anyhow.
            match roll(3) {
                0 => spans.reverse(),
                1 => {
                    let (mut put, mut gone) = (0, 0);
                    for (start, removed, inserted) in &mut spans {
                        *start = *start + put - gone;
                        put += *inserted;
                        gone += *removed;
                    }
                }
                _ => {}
            }
            let edits: Vec<Edit> = spans
                .iter()
                .map(|&(start, removed, inserted)| Edit { start, removed: "x".repeat(removed), inserted: "y".repeat(inserted) })
                .collect();
            let moved = Moved::by(&edits);
            searched += usize::from(!moved.landed.is_empty());
            for pos in 0..len + 10 {
                let walked = spans.iter().fold(pos, |pos, &(start, removed, inserted)| match pos {
                    _ if pos <= start => pos,
                    _ if pos >= start + removed => pos + inserted - removed,
                    _ => start,
                });
                assert_eq!(moved.map(pos), walked, "{pos} through {spans:?}");
            }
        }
        assert!(searched > 1000, "{searched}");
    }

    fn doc(text: &str) -> Document {
        Document::new(None, Rope::from_str(text))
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

        d.told();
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

    /// What underlines the links on screen finds the ones a click would.
    #[test]
    fn a_stretch_has_the_links_its_characters_have() {
        let lines = [
            "at src/main.rs:42:5: expected `;`, see https://example.com/a_b?c=1.",
            "import x from \"../my dir/util.js\"; // or www.example.com, ~/notes",
            "a / b // c /// d and/or README.md#L4, (./x.rs) C:\\dir foo::bar()",
        ];
        for line in lines {
            let d = doc(line);
            let mut by_character: Vec<(usize, usize, LinkTarget)> = Vec::new();
            for link in (0..line.chars().count()).filter_map(|at| d.link_at(at)) {
                // Just past the end of one still counts as on it.
                if by_character.last().is_none_or(|last| link.0 >= last.1) {
                    by_character.push(link);
                }
            }
            assert_eq!(d.links_in(0, d.len_chars()), by_character, "{line}");
        }
        assert!(doc("a / b // c").links_in(0, 10).is_empty(), "a separator is not the root folder");
        // One that began before the stretch is in it.
        assert_eq!(doc("see src/main.rs now").links_in(10, 19).len(), 1);
        // So is one the text does not spell.
        let mut d = doc("ask the docs about it");
        d.links = vec![crate::syntax::Link { line: 0, start: 4, end: 12, url: "https://example.com/x".into() }];
        for from in [0, 8] {
            assert_eq!(d.links_in(from, 21), vec![(4, 12, LinkTarget::Url("https://example.com/x".into()))]);
        }
    }

    /// The hunt is bounded, so one absurd line costs no more than any other.
    #[test]
    fn the_hunt_for_a_link_is_bounded() {
        let d = doc(&"x".repeat(200_000));
        assert!(d.link_at(100_000).is_none());
    }

    /// The splice a reload comes to *is* the difference between the two
    /// texts, and everything a recorded reload promises rests on it: applying
    /// it to what was here has to give exactly what the file holds, and
    /// undoing it has to give exactly what was here. If it is a character out
    /// at either end, one Ctrl+Z writes rubbish into the middle of the user's
    /// file — which is the failure the whole guard around histories exists to
    /// make impossible, arrived at from the inside.
    #[test]
    fn the_splice_between_two_texts_is_the_difference_between_them() {
        let cases = [
            // Nothing in common at either end.
            ("hello\n", "goodbye\n"),
            // A change in the middle, with both ends shared.
            ("a { color: #f80; }\n", "a { color: #010203; }\n"),
            // One character shorter above everything else — the rewrite the
            // editor does to its own settings.
            ("\"word_wrap\": false,\n1\n2\n", "\"word_wrap\": true,\n1\n2\n"),
            // Inserted at the very start, and at the very end.
            ("body\n", "head\nbody\n"),
            ("body\n", "body\ntail\n"),
            // Taken away at each end.
            ("head\nbody\n", "body\n"),
            ("body\ntail\n", "body\n"),
            // The whole file arriving, and the whole file going.
            ("", "everything\n"),
            ("everything\n", ""),
            // Where the shared prefix and the shared suffix want to overlap:
            // "ab" is a prefix of "abab" and also a suffix of it, and a splice
            // that counted both would remove text that is not there.
            ("ab", "abab"),
            ("abab", "ab"),
            ("aaa", "aaaa"),
            ("aaaa", "aaa"),
            // Not bytes: a char index into a rope, over text that is not one
            // byte per character.
            ("héllo wörld\n", "héllo, wörld\n"),
            ("𝔘𝔫𝔦\n", "𝔘𝔫𝔦𝔠𝔬𝔡𝔢\n"),
        ];
        for (old, new) in cases {
            let (from, to) = (Rope::from_str(old), Rope::from_str(new));
            let moved = Reload::new(&from, &to);
            assert!(!moved.unchanged(), "{old:?} and {new:?} differ");
            let splice = moved.edit(&from, &to);

            // Forwards: what was here, spliced, is what the file holds.
            let mut doc = Document::new(None, from.clone());
            doc.apply_edit(&splice);
            assert_eq!(doc.text.to_string(), new, "{old:?} -> {new:?}");

            // And backwards: the inverse of it is what was here, exactly.
            doc.apply_edit(&splice.inverse());
            assert_eq!(doc.text.to_string(), old, "{new:?} -> {old:?}");
        }

        // And a file that came back byte for byte has no splice at all: the
        // question is answered before one is asked for.
        let same = Rope::from_str("unchanged\n");
        assert!(Reload::new(&same, &same).unchanged());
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
