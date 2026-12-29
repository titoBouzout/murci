//! The lines a view is hiding.
//!
//! Folding is a property of the *view*, like the carets and the scroll: two
//! views of one rope fold independently, and one of them collapsing a function
//! is not the other one being asked anything. So `Folds` lives on
//! [`EditorView`](super::tab::EditorView) and never on the document.
//!
//! What a fold is, exactly: a *head* line, which stays on screen, and a run of
//! lines after it, which do not. Folds nest — folding a method and then the
//! class around it leaves two — but only the outermost of a nest is on screen,
//! since the one inside it has no head anybody can point at. So the list the
//! user made is kept whole and *projected* onto disjoint rows for the screen,
//! and opening a fold takes off one layer: what was folded inside it is on
//! screen again, still folded.
//!
//! # Two coordinates, and why
//!
//! With folds the screen no longer counts in document lines: the tenth visible
//! row of a file with a hundred lines collapsed above it is line 110. So a
//! view's `scroll_y` counts *visible* lines, and everything measured against
//! the screen — the scrollbar, the minimap, the end of the file, vertical
//! motion — goes through [`Folds::to_doc`] and [`Folds::to_visible`].
//!
//! Both are a binary search over the folds, never over the lines: a document
//! with one fold and a document with a thousand cost the same per row on
//! screen, and a view with no folds at all takes the identity fast path and
//! pays a `is_empty()`.
//!
//! # Moving over a fold, and arriving inside one
//!
//! A motion never opens a fold: it steps over it. Every motion's answer goes
//! through [`Folds::step_out`], so Right at the end of a folded line lands past
//! the block rather than inside it, and the block stays shut — one rule, not
//! one per arrow.
//!
//! What *is* allowed to open a fold is arriving somewhere by name: Go To Line,
//! a search hit, a definition jumped to. That is not moving — the user said
//! where — and a caret left in text nobody can see is a caret typing into the
//! dark. Since motions land outside and a click has no row inside a fold to
//! land on, anything found inside one got there by arriving, which is why
//! `AppState::sync_folds` can enforce it in one place instead of every jump
//! command having to remember.
//!
//! # Never stale
//!
//! A fold is authoritative — the user said "hide these lines" — so it is
//! stored the way a caret is, as character offsets that an edit shifts
//! ([`Folds::edited`], from `AppState::follow_edits`, so every view of the rope
//! follows one view's typing). The line numbers the screen needs are derived
//! from those offsets and carry the buffer version they were derived at;
//! `AppState::sync_folds` rebuilds the ones whose version has moved, once a
//! frame, before anything is drawn. A fold whose lines were edited away — its
//! head and its end now the same line — hides nothing and is dropped.
//!
//! The rebuild costs a lookup per fold, so it is skipped when it cannot change
//! anything: an edit below everything folded moves nothing, and an edit that
//! adds and removes no line leaves every fold on the line it was already on.
//! Between them that is nearly all typing.

use ropey::Rope;

use super::document::Edit;

/// A block to fold: its first line and its last, and whether only a language
/// server knows where that is.
pub struct Block {
    pub head: usize,
    pub end: usize,
    pub told: bool,
}

/// How far past a blank line the search for "does a block start here" will
/// look. A block's first line follows its head immediately or after a blank or
/// two; a longer gap than this is not a gap in a block, it is the end of one.
///
/// Small on purpose. This is the question the gutter asks about *every row on
/// screen*, every frame, so it is a per-frame cost multiplied by
/// the height of the window — and both the arrow and the fold behind it ask it
/// through the same constant, so they cannot come to different answers about
/// whether a block starts here.
pub const HEAD_GAP: usize = 4;

/// How much of a line is read to measure its indentation. A line indented past
/// this is one nothing sensible can be said about, and reading all of a
/// megabyte-long line to count its leading spaces is the loop this bounds.
const INDENT_SCAN: usize = 1024;

/// Indentation of a line in display columns, or `None` when the line is blank —
/// blank being "whitespace as far as [`INDENT_SCAN`]", which for any real file
/// is "whitespace to the end".
///
/// Blank is not an indentation of zero: an empty line in the middle of a
/// function would otherwise end the fold at it. It has no opinion, so the
/// lines around it are asked instead.
fn indent(text: &Rope, line: usize, tab_width: usize) -> Option<u32> {
    if line >= text.len_lines() {
        return None;
    }
    indent_of(text.line(line).chars(), tab_width)
}

/// The same, for a line already in hand: what the editor has laid out for the
/// screen answers it without asking the rope again.
pub fn indent_of(line: impl Iterator<Item = char>, tab_width: usize) -> Option<u32> {
    let tab = tab_width.max(1) as u32;
    let mut col = 0u32;
    for ch in line.take(INDENT_SCAN) {
        match ch {
            ' ' => col += 1,
            '\t' => col += tab - col % tab,
            '\n' | '\r' => return None,
            _ => return Some(col),
        }
    }
    None
}

/// The first line after `line` that has an indentation of its own, and what it
/// is. Blank lines are skipped, up to [`HEAD_GAP`] of them.
fn next_indented(text: &Rope, tab_width: usize, line: usize) -> Option<(usize, u32)> {
    let last = text.len_lines();
    for at in line + 1..(line + 1 + HEAD_GAP).min(last) {
        if let Some(col) = indent(text, at, tab_width) {
            return Some((at, col));
        }
    }
    None
}

/// Does a block start on this line? Which is to say: is the next line that
/// says anything indented past it?
///
/// This is the question the gutter asks about every row on screen, so it costs
/// one line's leading whitespace and — across a gap — at most [`HEAD_GAP`] of
/// them. Finding out where that block *ends* is [`extent`], and is only asked
/// when the user actually folds it.
pub fn foldable(text: &Rope, tab_width: usize, line: usize) -> bool {
    let Some(own) = indent(text, line, tab_width) else {
        return false;
    };
    next_indented(text, tab_width, line).is_some_and(|(_, col)| col > own)
}

/// The last line of the block that starts at `head`, or `None` when no block
/// starts there.
///
/// Indentation, and only indentation: it needs no parse, no language and no
/// server, so it answers for a file the editor has never seen a definition
/// for — which is most of the reason it is what folding is built on.
///
/// The trailing blank lines are left *out*. A blank line between two functions
/// belongs to neither, and folding it away closes the gap the file was written
/// with.
///
/// Proportional to the block it measures — a scan forward that stops the
/// moment the indentation comes back. That is the one unbounded-by-the-screen
/// loop in folding, and it is unavoidable: a fold has to know where it ends.
/// It runs once, when a person clicks.
pub fn extent(text: &Rope, tab_width: usize, head: usize) -> Option<usize> {
    let own = indent(text, head, tab_width)?;
    let (first, col) = next_indented(text, tab_width, head)?;
    if col <= own {
        return None;
    }
    let mut end = first;
    let mut at = first;
    while at < text.len_lines() {
        match indent(text, at, tab_width) {
            // Back out to the head's level or past it: the block is over, and
            // it ended at the last line that was actually in it.
            Some(col) if col <= own => break,
            Some(_) => end = at,
            // A blank line is in the block only if something in the block
            // follows it, which the line that does follow decides.
            None => {}
        }
        at += 1;
    }
    Some(end)
}

/// The blocks that are `level` deep by their indentation, the outermost being 1:
/// each the line it starts on and its last. Reads the whole text once.
pub fn at_level(text: &Rope, tab_width: usize, level: usize) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    // The blocks a line is in, and the last line that said anything.
    let mut open: Vec<(usize, u32)> = Vec::new();
    let mut last: Option<(usize, u32)> = None;
    let lines = text.lines().map(|line| indent_of(line.chars(), tab_width)).enumerate();
    for (line, col) in lines.filter_map(|(line, col)| Some((line, col?))) {
        if let Some((above, at)) = last {
            if col > at && line - above <= HEAD_GAP {
                open.push((above, at));
            }
            while let Some((head, _)) = open.pop_if(|(_, at)| *at >= col) {
                if open.len() + 1 == level {
                    found.push((head, above));
                }
            }
        }
        last = Some((line, col));
    }
    if let (Some(&(head, _)), Some((end, _))) = (level.checked_sub(1).and_then(|at| open.get(at)), last) {
        found.push((head, end));
    }
    found
}

/// The head of the block `line` heads or is in, where the indentation of that
/// block is not to be believed: it comes back to the head's at something that
/// closes nothing, as the text of a string or a label at the margin.
pub fn cut_short(text: &Rope, tab_width: usize, line: usize) -> Option<usize> {
    let head = if foldable(text, tab_width, line) { line } else { enclosing(text, tab_width, line)? };
    let (after, _) = next_indented(text, tab_width, extent(text, tab_width, head)?)?;
    let opener = text.chars_at(line_end(text, head)).reversed().take(INDENT_SCAN).find(|c| !c.is_whitespace());
    let closer = text.line(after).chars().take(INDENT_SCAN).find(|c| !c.is_whitespace());
    (matches!(opener, Some('{' | '(' | '[')) && !matches!(closer, Some('}' | ')' | ']'))).then_some(head)
}

/// How far back a caret sitting inside a block will look for the line that
/// heads it. A block deeper in the file than this is not one somebody meant to
/// fold by putting a caret in the middle of it, and the alternative — walking
/// to line one on a file where there is no enclosing block at all — is a scan
/// of the document on a keystroke.
const ENCLOSING_SCAN: usize = 4096;

/// The line heading the block `line` is inside — what "fold this" means when
/// the caret is in the body of a function rather than on its first line.
///
/// The nearest line above that is indented less and has something under it,
/// which for any indented language is the line the block opens on.
pub fn enclosing(text: &Rope, tab_width: usize, line: usize) -> Option<usize> {
    let own = indent(text, line, tab_width)?;
    // Nothing encloses column zero, and looking for it is the one case that
    // would walk the whole window above: no line can be indented less.
    if own == 0 {
        return None;
    }
    let floor = line.saturating_sub(ENCLOSING_SCAN);
    let mut at = line;
    while at > floor {
        at -= 1;
        match indent(text, at, tab_width) {
            Some(col) if col < own => return foldable(text, tab_width, at).then_some(at),
            _ => {}
        }
    }
    None
}

/// The lines heading the blocks `line` is inside, outermost first, the
/// innermost `most` of them: what a view pins above the text at its top.
///
/// A blank line is inside what the next line that says anything is inside, so
/// a header does not go away while one scrolls past.
pub fn heads(text: &Rope, tab_width: usize, line: usize, most: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let end = text.len_lines().min(line.saturating_add(ENCLOSING_SCAN));
    let Some(mut at) = (line..end).find(|&line| indent(text, line, tab_width).is_some()) else {
        return out;
    };
    while out.len() < most {
        let Some(head) = enclosing(text, tab_width, at) else { break };
        out.push(head);
        at = head;
    }
    out.reverse();
    out
}

/// Where a line's text ends, its terminator not counted.
pub fn line_end(text: &Rope, line: usize) -> usize {
    if line >= text.len_lines() {
        return text.len_chars();
    }
    text.line_to_char(line) + super::document::content_len(text.line(line))
}

/// Lines one edit takes out and another of the same batch puts back elsewhere,
/// which is what moving them past others is, and undoing it. A fold in them goes along.
struct Carried {
    from: usize,
    to: usize,
    /// Where the text itself starts in each, past the break it goes with.
    out: usize,
    back: usize,
    chars: usize,
}

impl Carried {
    fn map(&self, edits: &[Edit], at: (usize, usize)) -> Option<(usize, usize)> {
        use super::document::Moved;
        let before = Moved::by(&edits[..self.from]);
        let within = |pos: usize| before.map(pos).checked_sub(self.out).filter(|within| *within <= self.chars);
        let (head, end) = (within(at.0)?, within(at.1)?);
        let after = Moved::by(&edits[self.to + 1..]);
        Some((after.map(self.back + head), after.map(self.back + end)))
    }
}

fn carried(edits: &[Edit]) -> Vec<Carried> {
    const BREAKS: [char; 2] = ['\n', '\r'];
    let lead = |text: &str| text.chars().take_while(|c| BREAKS.contains(c)).count();
    let core = |text: &str| -> Option<String> { Some(text.trim_matches(BREAKS)).filter(|core| core.contains(BREAKS)).map(str::to_string) };
    // Only what has a line break in it can hold a fold.
    let mut put: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    for (to, edit) in edits.iter().enumerate().rev() {
        if let Some(core) = core(&edit.inserted) {
            put.entry(core).or_default().push(to);
        }
    }
    if put.is_empty() {
        return Vec::new();
    }
    let mut carried = Vec::new();
    for (from, edit) in edits.iter().enumerate() {
        let Some(core) = core(&edit.removed) else { continue };
        let Some(to) = put.get_mut(&core).and_then(Vec::pop).filter(|to| *to != from) else { continue };
        carried.push(Carried {
            from,
            to,
            out: edit.start + lead(&edit.removed),
            back: edits[to].start + lead(&edits[to].inserted),
            chars: core.chars().count(),
        });
    }
    carried
}

/// One fold, in the coordinates the screen counts in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Row {
    /// The line that stays visible.
    head: usize,
    /// The last line that does not. Always past `head`.
    end: usize,
    /// Lines hidden by the folds *above* this one — what turns a line number
    /// into a row number without walking anything.
    before: usize,
    /// The characters this fold hides, `from` inclusive and `to` exclusive.
    /// Kept so that "is anything at this offset out of sight" — which is asked
    /// of every caret, every frame a view has folds — is integer comparisons
    /// and not a lookup per caret in the rope.
    ///
    /// `from` is one past the *text* of the head line, not the start of the
    /// line below: on a file with CRLF terminators those are two different
    /// places, and the position between the `\r` and the `\n` is as much out
    /// of sight as the lines under it.
    ///
    /// A fold that runs to the end of the document — a Python file ending
    /// inside a block, which is most of them — has no character after it, so
    /// `to` is one past the last, and the end of the document is hidden like
    /// everything else in the block.
    from: usize,
    to: usize,
    /// Whether this fold runs to the end of the document, so a caret
    /// travelling forward out of it has nowhere past the block to land.
    tail: bool,
}

/// One fold as the user made it, before anything is worked out from it: the
/// anchors an edit shifts, and the lines they were last resolved to.
///
/// The two are kept in step by the rebuild and never disagree — the anchors are
/// where the text of a line ends, so the round trip is exact, and a break typed
/// in front of a line pushes its fold down with it. Having the lines here as well is
/// what lets a fold be named and removed without a lookup in the rope.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Span {
    at: (usize, usize),
    lines: (usize, usize),
    /// Whether a language server said it ends there, which the text alone would
    /// not say again.
    told: bool,
}

impl Row {
    /// Where a caret travelling forward lands when it steps out of this fold:
    /// the first character past the block, or — for a block that is the end of
    /// the file, with nothing past it — back on the line that heads it.
    ///
    /// Worked out rather than stored. It was a field once, and a field is a
    /// number somebody has to remember to move: it was left behind by the
    /// shortcut in `edited` twice, once by omission and once because the
    /// position it sat at was exactly the one a splice does not move.
    fn out(&self) -> usize {
        match self.tail {
            true => self.from - 1,
            false => self.to,
        }
    }
}

/// A folded block whose end only a language server knew, as a session keeps it.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Told {
    pub head: usize,
    pub end: usize,
    /// Of the lines it is made of. One that no longer matches is a fold that
    /// does not come back.
    pub mark: u64,
}

fn mark(text: &Rope, (head, end): (usize, usize)) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for line in text.lines_at(head).take(end + 1 - head) {
        line.chars().for_each(|c| c.hash(&mut hasher));
    }
    hasher.finish()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folds {
    /// Authoritative: every fold the user made, sorted, *including the ones
    /// inside other ones*. A fold nested in another is hidden by it and cannot
    /// be pointed at, but it has not stopped existing — opening the outer one
    /// has to leave the inner ones closed, or folding a file up and opening one
    /// function of it would flatten everything inside that function too.
    spans: Vec<Span>,
    /// What the screen sees: the same folds merged into disjoint runs, sorted
    /// by `head`, each with the running total above it. Every lookup is a
    /// binary search over this, and nesting has already been resolved away —
    /// the outermost fold is the one with a head to point at.
    rows: Vec<Row>,
    /// Lines hidden altogether.
    hidden: usize,
    /// The buffer version `rows` was derived from.
    version: u64,
}

impl Folds {
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many lines the view can actually show, out of `total` in the
    /// document. What the scrollbar, the minimap and the end of the file are
    /// all measured in.
    pub fn visible_lines(&self, total: usize) -> usize {
        total.saturating_sub(self.hidden)
    }

    /// The fold whose head is `line`, and where it ends.
    pub fn fold_at(&self, line: usize) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let at = self.rows.partition_point(|r| r.head < line);
        self.rows.get(at).filter(|r| r.head == line).map(|r| r.end)
    }

    /// Is this line hidden inside a fold? A fold's *head* is not hidden.
    pub fn hides(&self, line: usize) -> bool {
        self.covering(line).is_some()
    }

    /// The row whose fold hides `line`, if one does.
    fn covering(&self, line: usize) -> Option<&Row> {
        if self.rows.is_empty() {
            return None;
        }
        let at = self.rows.partition_point(|r| r.head < line);
        self.rows
            .get(at.checked_sub(1)?)
            .filter(|r| line > r.head && line <= r.end)
    }

    /// The line on screen that a hidden one is folded under.
    pub fn head_of(&self, line: usize) -> Option<usize> {
        self.covering(line).map(|row| row.head)
    }

    /// The next line the view would draw after `line`: the one after it, or the
    /// one after the fold it heads.
    pub fn next_line(&self, line: usize) -> usize {
        match self.fold_at(line) {
            Some(end) => end + 1,
            None => line + 1,
        }
    }

    /// Which row a document line is drawn on. A hidden line answers with the
    /// head that hides it — that is where it is on screen, because that is the
    /// line the user is looking at instead of it.
    pub fn to_visible(&self, line: usize) -> usize {
        if self.rows.is_empty() {
            return line;
        }
        let at = self.rows.partition_point(|r| r.head <= line);
        let Some(row) = at.checked_sub(1).and_then(|i| self.rows.get(i)) else {
            return line;
        };
        if line <= row.end {
            row.head - row.before
        } else {
            line - row.before - (row.end - row.head)
        }
    }

    /// And back: which document line a row shows.
    pub fn to_doc(&self, visible: usize) -> usize {
        if self.rows.is_empty() {
            return visible;
        }
        // `head - before` is where each fold's head is drawn, and it increases
        // with the folds: the last one drawn at or above `visible` is the one
        // whose hidden lines this row is counted past.
        let at = self
            .rows
            .partition_point(|r| r.head - r.before <= visible);
        let Some(row) = at.checked_sub(1).and_then(|i| self.rows.get(i)) else {
            return visible;
        };
        let head_row = row.head - row.before;
        if visible == head_row {
            row.head
        } else {
            visible + row.before + (row.end - row.head)
        }
    }

    /// The head lines, for a session to carry — every fold, nested ones
    /// included, so a file comes back folded the way it was left. Only the
    /// heads: where each fold *ends* is worked out again from the text it is
    /// restored against, which is the only honest thing to do with a file that
    /// may have been edited by something else in the meantime.
    #[cfg(test)]
    pub fn heads(&self) -> Vec<usize> {
        self.spans.iter().map(|s| s.lines.0).collect()
    }

    /// The same for a session: the heads the text says the end of, and the
    /// blocks a server did, whole and with a mark of what is in them.
    pub fn kept(&self, text: &Rope) -> (Vec<usize>, Vec<Told>) {
        let (told, read): (Vec<&Span>, Vec<&Span>) = self.spans.iter().partition(|span| span.told);
        let told = told.iter().map(|span| Told { head: span.lines.0, end: span.lines.1, mark: mark(text, span.lines) });
        (read.iter().map(|span| span.lines.0).collect(), told.collect())
    }

    /// Fold what a server said folds, before it has said anything: only where
    /// the lines are the very ones it was said of.
    pub fn restore_told(&mut self, text: &Rope, version: u64, told: &[Told]) {
        let same = |block: &&Told| block.end < text.len_lines() && block.head < block.end && mark(text, (block.head, block.end)) == block.mark;
        for block in told.iter().filter(same) {
            self.add(text, block.head, block.end, true);
        }
        self.rebuild(text, version);
    }

    /// The heads the screen has an arrow for: the outermost folds. What a test
    /// asks about when it means "what is closed", as against `heads`, which is
    /// everything that is remembered.
    #[cfg(test)]
    fn visible_heads(&self) -> Vec<usize> {
        self.rows.iter().map(|r| r.head).collect()
    }

    /// Fold the block at `head`, which ends at `end`.
    pub fn fold(&mut self, text: &Rope, version: u64, head: usize, end: usize) {
        self.add(text, head, end, false);
        self.rebuild(text, version);
    }

    /// The same for a block only a language server knows the end of.
    pub fn fold_told(&mut self, text: &Rope, version: u64, head: usize, end: usize) {
        self.add(text, head, end, true);
        self.rebuild(text, version);
    }

    /// The same for many at once, which are worked out once.
    pub fn fold_all(&mut self, text: &Rope, version: u64, blocks: Vec<Block>) {
        for block in blocks {
            self.add(text, block.head, block.end, block.told);
        }
        self.rebuild(text, version);
    }

    /// Whether a fold on screen starts in `first..=last`.
    pub fn any_in(&self, first: usize, last: usize) -> bool {
        let at = self.rows.partition_point(|row| row.head < first);
        self.rows.get(at).is_some_and(|row| row.head <= last)
    }

    /// Open the folds on screen that start in any of these runs of lines, one
    /// layer of each as [`Folds::unfold`] does, or all of them.
    pub fn unfold_in(&mut self, text: &Rope, version: u64, runs: &[(usize, usize)], every_layer: bool) {
        let is_in = |line: usize| runs.iter().any(|&(first, last)| (first..=last).contains(&line));
        let heads: std::collections::HashSet<usize> = self.rows.iter().map(|row| row.head).filter(|&head| is_in(head)).collect();
        self.spans.retain(|span| !(heads.contains(&span.lines.0) || every_layer && is_in(span.lines.0)));
        self.rebuild(text, version);
    }

    /// Open the fold at `line`, or hiding it, and every one inside it.
    pub fn unfold_inside(&mut self, text: &Rope, version: u64, line: usize) {
        let Some((head, end)) = self.rows.iter().map(|row| (row.head, row.end)).find(|&(head, end)| (head..=end).contains(&line)) else { return };
        self.spans.retain(|span| !(head..=end).contains(&span.lines.0));
        self.rebuild(text, version);
    }

    fn add(&mut self, text: &Rope, head: usize, end: usize, told: bool) {
        if end <= head || head >= text.len_lines() {
            return;
        }
        let end = end.min(text.len_lines() - 1);
        self.spans.push(Span {
            at: (line_end(text, head), line_end(text, end)),
            lines: (head, end),
            told,
        });
    }

    /// Unfold whatever is folded at `line` — the fold it heads, or the fold
    /// that hides it. `true` when something was actually unfolded.
    ///
    /// One layer, not all of them: what goes is the outermost fold at that
    /// line, and anything that was folded inside it is on screen again as its
    /// own closed block. Pressing again opens the next layer down, which is
    /// what folding by hand and then opening it back up should feel like.
    pub fn unfold(&mut self, text: &Rope, version: u64, line: usize) -> bool {
        let head = match self.fold_at(line) {
            Some(_) => Some(line),
            None => self.covering(line).map(|r| r.head),
        };
        let Some(head) = head else { return false };
        let before = self.spans.len();
        self.spans.retain(|s| s.lines.0 != head);
        if self.spans.len() == before {
            return false;
        }
        self.rebuild(text, version);
        true
    }

    pub fn clear(&mut self) {
        self.spans.clear();
        self.rows.clear();
        self.hidden = 0;
    }

    /// Fold every one of these heads, working the extent of each out from the
    /// text. How a session comes back: the file may have been edited by
    /// something else since it was written, so the head lines are taken as
    /// given and every block is measured again.
    pub fn set_heads(&mut self, text: &Rope, version: u64, tab_width: usize, heads: &[usize]) {
        self.clear();
        for head in heads {
            if let Some(end) = extent(text, tab_width, *head) {
                self.add(text, *head, end, false);
            }
        }
        self.rebuild(text, version);
    }

    /// The text changed under these folds: move them with it, exactly as the
    /// carets move.
    ///
    /// Two ways out before the rebuild, because this runs on every keystroke
    /// and the rebuild is a lookup in the rope per fold:
    ///
    /// - every edit is *below* everything folded, so no anchor moves at all.
    ///   Typing under what you folded is the ordinary case, and it costs a
    ///   comparison per edit;
    /// - no edit adds or removes a line. Text cannot merge or split lines
    ///   without a newline, so every fold is still on the line it was on: the
    ///   anchors shift, and nothing derived from them changes. Costs integer
    ///   arithmetic over the folds and no rope at all.
    pub fn edited(&mut self, edits: &[Edit], text: &Rope, version: u64) {
        if self.spans.is_empty() {
            self.version = version;
            return;
        }
        // Note what this cannot say yes to: a fold running to the end of the
        // file, whose exclusive end is one *past* the last character, so no
        // edit can start after it. That is not a missed saving, it is the
        // answer — where such a fold stops is "the end", and appending to the
        // file moves it. Anything else that reached this path would have to
        // know that.
        let below = self
            .rows
            .last()
            .is_some_and(|last| edits.iter().all(|e| e.start >= last.to));
        if below {
            self.version = version;
            return;
        }
        let moved = super::document::Moved::by(edits);
        let shift = |pos: usize| moved.map(pos);
        let same_lines = edits
            .iter()
            .all(|e| !e.removed.contains(['\n', '\r']) && !e.inserted.contains(['\n', '\r']));
        if same_lines {
            // Past the anchor and back: what is typed at the end of a line is that line's.
            for span in self.spans.iter_mut() {
                span.at = (shift(span.at.0 + 1) - 1, shift(span.at.1 + 1) - 1);
            }
            // The rows keep their line numbers; every character offset they
            // carry has moved. All of them — `out` is where a motion steps to,
            // and one left behind sends the caret a few characters short of
            // where the block ends.
            for row in self.rows.iter_mut() {
                row.from = shift(row.from);
                row.to = shift(row.to);
            }
            self.version = version;
            return;
        }
        self.shift_anchors(edits);
        self.rebuild(text, version);
    }

    /// Move the anchors under a splice, and nothing else. The one thing every
    /// path through [`Folds::edited`] agrees on.
    fn shift_anchors(&mut self, edits: &[Edit]) {
        let moved = super::document::Moved::by(edits);
        let carried = carried(edits);
        for span in self.spans.iter_mut() {
            let with_its_lines = carried.iter().find_map(|lines| lines.map(edits, span.at));
            span.at = with_its_lines.unwrap_or((moved.map(span.at.0), moved.map(span.at.1)));
        }
    }

    /// What [`Folds::edited`] would answer with none of its shortcuts: the
    /// anchors moved and everything worked out again from the text.
    ///
    /// The reference the shortcuts are checked against, and the reason there is
    /// a test that checks them: a shortcut updates the derived numbers by hand,
    /// so it is right until somebody adds a number and updates the rebuild
    /// only. That has already happened once — `out`, where a motion steps to,
    /// went un-shifted and sent the caret a few characters short of the end of
    /// a block.
    #[cfg(test)]
    fn edited_the_long_way(&mut self, edits: &[Edit], text: &Rope, version: u64) {
        self.shift_anchors(edits);
        self.rebuild(text, version);
    }

    /// The file was reloaded under these folds. There are no edits to walk —
    /// the whole rope was replaced — so the anchors move the way the carets do,
    /// through what the two texts agree about at either end.
    pub fn moved(&mut self, reload: &super::document::Reload, text: &Rope, version: u64) {
        if self.spans.is_empty() {
            self.version = version;
            return;
        }
        for span in self.spans.iter_mut() {
            span.at = (reload.map(span.at.0), reload.map(span.at.1));
        }
        self.rebuild(text, version);
    }

    /// Bring the line numbers back in step with the text, if the text has moved
    /// since they were worked out. Called once a frame, before anything reads
    /// them: lazy, never stale.
    pub fn sync(&mut self, text: &Rope, version: u64) {
        if self.version != version {
            self.rebuild(text, version);
        }
    }

    /// The one place `rows` is written: sort the anchors into line numbers,
    /// drop what no longer hides anything, absorb what nests, and add up.
    ///
    /// Costs one `char_to_line` per fold, and only when the buffer version has
    /// moved — which for typing inside one line is once per keystroke over a
    /// list the user made by hand.
    fn rebuild(&mut self, text: &Rope, version: u64) {
        self.version = version;
        let len = text.len_chars();
        // The anchors say where each fold is now; the lines follow from them.
        // A fold whose lines were edited away hides nothing and goes.
        for span in self.spans.iter_mut() {
            span.lines = (
                text.char_to_line(span.at.0.min(len)),
                text.char_to_line(span.at.1.min(len)),
            );
        }
        self.spans.retain(|s| s.lines.1 > s.lines.0);
        self.spans.sort_unstable_by_key(|s| s.lines);
        self.spans.dedup_by_key(|s| s.lines);
        // Back to line ends, so the two halves of a span cannot drift apart
        // over a run of edits.
        for span in self.spans.iter_mut() {
            span.at = (
                line_end(text, span.lines.0),
                line_end(text, span.lines.1),
            );
        }

        // The rows are the projection of that onto the screen: overlapping and
        // nested folds are one run, because between them they hide one stretch
        // of lines and the eye meets one arrow.
        self.rows.clear();
        for span in &self.spans {
            let (head, end) = span.lines;
            if let Some(last) = self.rows.last_mut().filter(|last| head <= last.end) {
                last.end = last.end.max(end);
                continue;
            }
            self.rows.push(Row {
                head,
                end,
                before: 0,
                from: 0,
                to: 0,
                tail: false,
            });
        }
        self.total(text);
    }

    /// The running totals and the hidden character ranges, from the line
    /// numbers. Everything else about a row follows from `head` and `end`.
    fn total(&mut self, text: &Rope) {
        let lines = text.len_lines();
        let len = text.len_chars();
        self.hidden = 0;
        for row in self.rows.iter_mut() {
            row.before = self.hidden;
            self.hidden += row.end - row.head;
            row.from = line_end(text, row.head) + 1;
            row.tail = row.end + 1 >= lines;
            row.to = if row.tail {
                len + 1
            } else {
                text.line_to_char(row.end + 1)
            };
        }
    }

    /// Which folds are hiding one of these positions — the heads to unfold so
    /// that nothing on this list is out of sight.
    ///
    /// This is how "a caret is never in text nobody can see" is enforced, and
    /// it is asked of every caret rather than of the primary one, because
    /// every caret is a cursor. `positions` must be ascending, which the
    /// carets are by their own invariant; folds are ascending and disjoint by
    /// theirs. So it is one walk of the two lists together, in character
    /// offsets the rebuild already worked out — no lookup, no search, and
    /// nothing at all for the views that have no folds.
    pub fn heads_hiding(&self, positions: impl Iterator<Item = usize>) -> Vec<usize> {
        let mut heads: Vec<usize> = Vec::new();
        if self.rows.is_empty() {
            return heads;
        }
        let mut at = 0usize;
        for pos in positions {
            while self.rows.get(at).is_some_and(|r| r.to <= pos) {
                at += 1;
            }
            let Some(row) = self.rows.get(at) else { break };
            if pos >= row.from && heads.last() != Some(&row.head) {
                heads.push(row.head);
            }
        }
        heads
    }

    /// Whether the line numbers still describe this version of the buffer —
    /// asked before the rope is fetched, so a folded view that nobody has typed
    /// in costs a comparison per frame rather than a snapshot.
    pub fn is_stale(&self, version: u64) -> bool {
        self.version != version
    }

    /// The fold hiding one character, if one is. The same question
    /// [`Folds::heads_hiding`] answers for a list, as a binary search for the
    /// one caller that has a single offset to ask about.
    pub fn head_hiding(&self, pos: usize) -> Option<usize> {
        Some(self.row_hiding(pos)?.head)
    }

    fn row_hiding(&self, pos: usize) -> Option<&Row> {
        if self.rows.is_empty() {
            return None;
        }
        let at = self.rows.partition_point(|r| r.to <= pos);
        self.rows.get(at).filter(|r| pos >= r.from)
    }

    /// A position moved *out* of whatever fold it landed in, the way the caret
    /// was already travelling: forward to the first character past the block,
    /// back to the end of the line that heads it.
    ///
    /// This is the whole of "a motion steps over a fold". Every motion — an
    /// arrow, a word, a page, the end of the document — comes through here, so
    /// there is one rule and no motion can be added that forgets it: pressing
    /// Right at the end of a folded line moves past the block, not into it, and
    /// the fold stays shut. Costs a binary search, and nothing at all in a view
    /// with no folds.
    ///
    /// Note what this deliberately does *not* do: open the fold. A caret
    /// arriving somewhere by name — Go To Line, a search hit, a definition —
    /// is not moving, and that is the one thing allowed to unfold, in
    /// `AppState::sync_folds`. Because motions land outside, anything left
    /// inside a fold got there by arriving.
    pub fn step_out(&self, pos: usize, forward: bool) -> usize {
        match self.row_hiding(pos) {
            Some(row) if forward => row.out(),
            Some(row) => row.from - 1,
            None => pos,
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "fn a() {\n    one();\n    two();\n}\n\nfn b() {\n    three();\n}\n";

    #[test]
    fn the_heads_of_a_line_are_its_blocks_outermost_first() {
        let text = Rope::from_str("mod m {\n    fn f() {\n        if x {\n            y();\n        }\n    }\n}\n");
        assert_eq!(heads(&text, 4, 3, 3), [0, 1, 2]);
        assert_eq!(heads(&text, 4, 3, 2), [1, 2], "the innermost when there are more");
        assert!(heads(&text, 4, 0, 3).is_empty());
    }

    #[test]
    fn a_blank_line_is_headed_by_what_heads_the_line_after_it() {
        let text = Rope::from_str("class A {\n\tnew() {\n\t\tone()\n\n\t\ttwo()\n\t}\n\n\tb() {}\n}\n\nlast()\n\n");
        assert_eq!(heads(&text, 4, 3, 5), [0, 1], "between two statements");
        assert_eq!(heads(&text, 4, 6, 5), [0], "between two methods");
        assert!(heads(&text, 4, 9, 5).is_empty(), "past the class");
        assert!(heads(&text, 4, 11, 5).is_empty(), "at the end of the file");
    }

    fn rope() -> Rope {
        Rope::from_str(CODE)
    }

    #[test]
    fn a_block_is_the_lines_indented_under_its_first_line() {
        let text = rope();
        assert!(foldable(&text, 4, 0));
        assert_eq!(extent(&text, 4, 0), Some(2));
        // The blank line between the two functions belongs to neither.
        assert!(foldable(&text, 4, 5));
        assert_eq!(extent(&text, 4, 5), Some(6));
    }

    /// Every shortcut in `edited` must answer exactly what the long way round
    /// answers — for any edit, anywhere.
    ///
    /// This is a guard on a *class* of bug rather than on a case. A shortcut
    /// updates the derived numbers by hand, so it stays right only as long as
    /// nobody adds a number and updates the rebuild alone; that has happened
    /// once already, and this fails the moment it happens again. `Folds` is
    /// compared whole — anchors, rows, hidden count, version — so a field added
    /// tomorrow is covered without anybody remembering to come back here.
    #[test]
    fn every_shortcut_agrees_with_working_it_out_again() {
        // A file with two blocks, one nested, and one that runs to the end —
        // which is the case with no character after it to step out to.
        let base = "fn a() {\n    one();\n    if x {\n        deep();\n    }\n}\n\nfn b() {\n    two();";
        let heads = [0usize, 2, 7];

        let mut cases = 0;
        for head_set in [&heads[..1], &heads[..2], &heads[..], &heads[2..]] {
            let text = Rope::from_str(base);
            let mut folds = Folds::default();
            folds.set_heads(&text, 1, 4, head_set);
            assert!(!folds.is_empty(), "the fixture folded nothing");

            // Every position that means something to a fold — above it, on its
            // head, inside it, on its last hidden line, just after it, and the
            // end of the file — times every shape of edit.
            let mut spots: Vec<usize> = vec![0, text.len_chars()];
            for line in 0..text.len_lines() {
                spots.push(text.line_to_char(line));
                spots.push(line_end(&text, line));
            }
            spots.sort_unstable();
            spots.dedup();

            for at in spots {
                for inserted in ["", "x", "xy", "\n", "a\nb", "\n\n"] {
                    for removed in [0usize, 1, 3, 12, 40] {
                        let removed = removed.min(text.len_chars() - at);
                        if removed == 0 && inserted.is_empty() {
                            continue;
                        }
                        let edit = Edit {
                            start: at,
                            removed: text.slice(at..at + removed).to_string(),
                            inserted: inserted.to_string(),
                        };
                        let mut after = text.clone();
                        if removed > 0 {
                            after.remove(at..at + removed);
                        }
                        if !inserted.is_empty() {
                            after.insert(at, inserted);
                        }

                        let edits = std::slice::from_ref(&edit);
                        let mut fast = folds.clone();
                        fast.edited(edits, &after, 2);
                        let mut slow = folds.clone();
                        slow.edited_the_long_way(edits, &after, 2);
                        assert_eq!(
                            fast, slow,
                            "at {at}, -{removed} +{inserted:?}, heads {head_set:?}"
                        );
                        cases += 1;
                    }
                }
            }
        }
        assert!(cases > 1000, "only {cases} cases: the matrix collapsed");
    }

    /// A blank line or two between a head and its body is a gap in the block,
    /// not the end of it — and past that it is the end. Whatever the answer,
    /// the arrow in the gutter and the fold behind it give the same one,
    /// because both ask through the same constant.
    #[test]
    fn the_arrow_and_the_fold_agree_about_where_a_block_starts() {
        for gap in 0..HEAD_GAP + 2 {
            let text = Rope::from_str(&format!("def f():{}\n    x\n", "\n".repeat(gap)));
            let reachable = gap < HEAD_GAP;
            assert_eq!(foldable(&text, 4, 0), reachable, "a gap of {gap}");
            assert_eq!(
                extent(&text, 4, 0).is_some(),
                reachable,
                "the arrow and the fold disagree at a gap of {gap}"
            );
            if reachable {
                assert_eq!(extent(&text, 4, 0), Some(gap + 1));
            }
        }
    }

    /// A block that ran to the end of the file stops running there once the
    /// file is longer: what was appended is below it, on screen, not swallowed
    /// by a fold that happened to reach the end when it was made.
    #[test]
    fn appending_to_a_file_that_ends_inside_a_fold_is_not_folded() {
        let mut text = Rope::from_str("def m():\n    one()");
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 1);
        assert_eq!(folds.visible_lines(2), 1, "the whole file is one row");

        let at = text.len_chars();
        let edit = Edit {
            start: at,
            removed: String::new(),
            inserted: "\nnext()".into(),
        };
        text.insert(at, &edit.inserted);
        folds.edited(std::slice::from_ref(&edit), &text, 2);

        assert_eq!(folds.heads(), vec![0], "still folded");
        assert_eq!(folds.visible_lines(3), 2, "and the new line is on screen");
        // And a motion out of the fold now has somewhere to land.
        let head_end = line_end(&text, 0);
        assert_eq!(folds.step_out(head_end + 1, true), text.line_to_char(2));
    }

    #[test]
    fn a_level_is_every_block_as_deep_as_that() {
        let text = Rope::from_str("a\n  b\n    c\n\n  d\n    e\n      f\n\ng\nh\n\ti\n\nj\n");
        assert_eq!(at_level(&text, 4, 1), [(0, 6), (9, 10)]);
        assert_eq!(at_level(&text, 4, 2), [(1, 2), (4, 6)]);
        assert_eq!(at_level(&text, 4, 3), [(5, 6)]);
        assert_eq!((at_level(&text, 4, 4), at_level(&text, 4, 0)), (vec![], vec![]));
        // Open to the end of the text, and each as long as folding it alone says.
        let open = Rope::from_str("x\n    y\n  z\n    w\n\n\n\n\n\n\n        far\n");
        assert_eq!((at_level(&open, 4, 1), at_level(&open, 4, 2)), (vec![(0, 10)], vec![(2, 10)]));
        for (text, level) in [(&text, 1), (&text, 2), (&open, 1), (&open, 2)] {
            for (head, end) in at_level(text, 4, level) {
                assert_eq!(extent(text, 4, head), Some(end));
            }
        }
    }

    #[test]
    fn a_line_with_nothing_under_it_folds_nothing() {
        let text = rope();
        assert!(!foldable(&text, 4, 1));
        assert_eq!(extent(&text, 4, 1), None);
        assert_eq!(extent(&text, 4, 3), None);
    }

    /// What closes the block may be believed, and what only stands at the margin not.
    #[test]
    fn a_block_is_cut_short_by_what_only_stands_at_the_margin() {
        let short = |text: &str, line| cut_short(&Rope::from_str(text), 4, line) == Some(0);
        assert!(short("f() {\n    s = `\ntext\n`;\n    g();\n}\n", 0));
        assert!(short("f() {\n    a();\n#endif\n    b();\n}\n", 1));
        assert!(!short("if (a) {\n    b();\n} else {\n    c();\n}\n", 0));
        assert!(!short("def f():\n    pass\nx = 1\n", 0));
        assert!(!short("f() {\n    a();\n", 0));
    }

    #[test]
    fn rows_and_lines_are_inverses_of_each_other() {
        let text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 2);
        assert_eq!(folds.visible_lines(8), 6);
        assert_eq!(folds.visible_lines(text.len_lines()), text.len_lines() - 2);

        // The head is drawn where it was; what follows the fold moves up.
        assert_eq!(folds.to_visible(0), 0);
        assert_eq!(folds.to_visible(3), 1);
        assert_eq!(folds.to_visible(5), 3);
        // A hidden line is drawn where its head is.
        assert_eq!(folds.to_visible(1), 0);
        assert_eq!(folds.to_visible(2), 0);

        assert_eq!(folds.to_doc(0), 0);
        assert_eq!(folds.to_doc(1), 3);
        assert_eq!(folds.to_doc(3), 5);
        for line in [0usize, 3, 4, 5, 6, 7] {
            assert_eq!(folds.to_doc(folds.to_visible(line)), line, "line {line}");
        }
    }

    #[test]
    fn two_folds_add_up() {
        let text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 2);
        folds.fold(&text, 1, 5, 6);
        assert_eq!(folds.visible_lines(9), 6);
        assert_eq!(folds.to_visible(7), 7 - 3);
        assert_eq!(folds.to_doc(4), 7);
        assert_eq!(folds.next_line(0), 3);
        assert_eq!(folds.next_line(3), 4);
        assert_eq!(folds.next_line(5), 7);
    }

    /// A fold inside another is hidden by it — one arrow, one run of hidden
    /// lines — but it has not stopped existing: opening the outer one leaves it
    /// closed, which is what makes folding a class around a folded method
    /// something you can take back a layer at a time.
    #[test]
    fn a_fold_inside_a_fold_survives_the_one_around_it() {
        let text = Rope::from_str("a\n  b\n    c\n    d\n  e\nf\n");
        let mut folds = Folds::default();
        folds.fold(&text, 1, 1, 3);
        folds.fold(&text, 1, 0, 4);
        // One block on screen, hiding everything under line 0.
        assert_eq!(folds.visible_heads(), vec![0]);
        assert_eq!(folds.visible_lines(7), 3);
        // Both are remembered, so both are carried across a restart.
        assert_eq!(folds.heads(), vec![0, 1]);

        // Opening it takes off one layer: the inner fold is on screen again,
        // and still closed.
        assert!(folds.unfold(&text, 1, 0));
        assert_eq!(folds.visible_heads(), vec![1]);
        assert_eq!(folds.visible_lines(7), 5);
        assert!(folds.unfold(&text, 1, 1));
        assert!(folds.is_empty());
    }

    /// Typing where it cannot move a fold does not cost a rebuild — and, much
    /// more to the point, does not move one either.
    #[test]
    fn an_edit_that_moves_no_line_leaves_every_fold_where_it_was() {
        let mut text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 2);
        folds.fold(&text, 1, 5, 6);

        // A word typed into the head of the first block: no newline, so the
        // lines are exactly where they were.
        let edit = Edit {
            start: 3,
            removed: String::new(),
            inserted: "xy".into(),
        };
        text.insert(3, &edit.inserted);
        folds.edited(std::slice::from_ref(&edit), &text, 2);
        assert_eq!(folds.heads(), vec![0, 5]);
        assert_eq!(folds.visible_lines(9), 6);
        // And what is out of sight is still out of sight, at its new offsets.
        assert_eq!(folds.head_hiding(text.line_to_char(1)), Some(0));
        assert_eq!(folds.head_hiding(text.line_to_char(6)), Some(5));

        // The same again below everything folded: nothing to do at all.
        let end = text.len_chars();
        let edit = Edit {
            start: end,
            removed: String::new(),
            inserted: "// tail\n".into(),
        };
        text.insert(end, &edit.inserted);
        folds.edited(std::slice::from_ref(&edit), &text, 3);
        assert_eq!(folds.heads(), vec![0, 5]);
        assert_eq!(folds.visible_lines(10), 7);
    }

    #[test]
    fn unfolding_names_the_fold_by_any_line_it_hides() {
        let text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 2);
        assert!(folds.hides(1));
        assert!(!folds.hides(0));
        assert!(folds.unfold(&text, 1, 2));
        assert!(folds.is_empty());
        assert_eq!(folds.visible_lines(9), 9);
        assert!(!folds.unfold(&text, 1, 2));
    }

    #[test]
    fn an_edit_above_a_fold_carries_it_down() {
        let mut text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 5, 6);
        assert_eq!(folds.heads(), vec![5]);

        let edit = Edit {
            start: 0,
            removed: String::new(),
            inserted: "// a note\n".into(),
        };
        text.insert(0, &edit.inserted);
        folds.edited(std::slice::from_ref(&edit), &text, 2);
        assert_eq!(folds.heads(), vec![6]);
        assert_eq!(folds.visible_lines(10), 9);
    }

    #[test]
    fn a_break_typed_in_front_of_a_folded_line_takes_the_fold_down() {
        for (at, inserted, head) in [(5, "\n", 6), (5, "// note\n// more\n", 7), (5, "\r\n", 6), (6, "x", 5), (5, "x", 5)] {
            let mut text = rope();
            let mut folds = Folds::default();
            folds.fold(&text, 1, 5, 6);
            let start = text.line_to_char(at);
            text.insert(start, inserted);
            folds.edited(&[Edit { start, removed: String::new(), inserted: inserted.into() }], &text, 2);
            assert_eq!(folds.heads(), [head], "{inserted:?} at line {at}");
            assert_eq!(folds.visible_lines(9), 8);
        }
        // At the end of the head, the new line is the block's.
        let mut text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 5, 6);
        let start = line_end(&text, 5);
        text.insert(start, "\n");
        folds.edited(&[Edit { start, removed: String::new(), inserted: "\n".into() }], &text, 2);
        assert_eq!(folds.heads(), [5]);
    }

    #[test]
    fn a_fold_whose_lines_went_away_goes_with_them() {
        let mut text = rope();
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 2);
        // The whole block, head and body, deleted.
        let end = text.line_to_char(3);
        let edit = Edit {
            start: 0,
            removed: text.slice(0..end).to_string(),
            inserted: String::new(),
        };
        text.remove(0..end);
        folds.edited(std::slice::from_ref(&edit), &text, 2);
        assert!(folds.is_empty());
    }

    #[test]
    fn nothing_folded_costs_nothing_and_maps_to_itself() {
        let folds = Folds::default();
        for line in [0usize, 1, 900] {
            assert_eq!(folds.to_visible(line), line);
            assert_eq!(folds.to_doc(line), line);
            assert_eq!(folds.next_line(line), line + 1);
        }
        assert_eq!(folds.visible_lines(900), 900);
    }

    /// A block only a server knew comes back where its lines are the same, and
    /// not where they are not.
    #[test]
    fn a_told_fold_comes_back_to_the_same_lines() {
        let text = Rope::from_str("use a;\nuse b;\nuse c;\nfn x() {}\n");
        let mut folds = Folds::default();
        folds.fold_told(&text, 1, 0, 2);
        let (heads, told) = folds.kept(&text);
        assert!(heads.is_empty());
        let mut back = Folds::default();
        back.restore_told(&text, 1, &told);
        assert_eq!(back.fold_at(0), Some(2));
        assert_eq!(back.kept(&text).1, told, "and is kept again");
        for changed in ["use a;\nuse z;\nuse c;\nfn x() {}\n", "use a;\n", ""] {
            let mut back = Folds::default();
            back.restore_told(&Rope::from_str(changed), 1, &told);
            assert!(back.heads().is_empty(), "{changed:?}");
        }
    }
}
