//! The lines a view is hiding.
//!
//! Folding is a property of the *view*, like the carets and the scroll: two
//! views of one rope fold independently, and one of them collapsing a function
//! is not the other one being asked anything. So `Folds` lives on
//! [`EditorView`](super::tab::EditorView) and never on the document.
//!
//! What a fold is, exactly: a *head* line, which stays on screen, and a run of
//! lines after it, which do not. Nothing else. There is no tree of nested
//! regions — a fold that lands inside another is absorbed by it, because the
//! outer one already hides the inner one's head and a hidden head is a thing
//! nobody can point at.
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

use ropey::Rope;

use super::document::Edit;

/// How far past a blank line the search for "does a block start here" will
/// look. A run of empty lines longer than this is not a gap in a block, it is
/// the end of one — and this is what keeps the question a visible row asks
/// about itself from becoming a scan of the file below it.
const BLANK_RUN: usize = 64;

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
    let tab = tab_width.max(1) as u32;
    let mut col = 0u32;
    for ch in text.line(line).chars().take(INDENT_SCAN) {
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
/// is. Blank lines are skipped, up to [`BLANK_RUN`] of them.
fn next_indented(text: &Rope, tab_width: usize, line: usize) -> Option<(usize, u32)> {
    let last = text.len_lines();
    for at in line + 1..(line + 1 + BLANK_RUN).min(last) {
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
/// one line's leading whitespace and — across a gap — at most [`BLANK_RUN`] of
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
    from: usize,
    to: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folds {
    /// Authoritative: `(head, end)` as character offsets, so an edit moves a
    /// fold the way it moves a caret. Kept in step with `rows` — the rebuild
    /// writes both — so this is never the odd one out.
    spans: Vec<(usize, usize)>,
    /// The same folds as line numbers, sorted by `head`, disjoint, each with
    /// the running total above it. Every lookup is a binary search over this.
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

    /// The head lines, for a session to carry. Only the heads: where each fold
    /// *ends* is worked out again from the text it is restored against, which
    /// is the only honest thing to do with a file that may have been edited by
    /// something else in the meantime.
    pub fn heads(&self) -> Vec<usize> {
        self.rows.iter().map(|r| r.head).collect()
    }

    /// Fold the block at `head`, which ends at `end`.
    pub fn fold(&mut self, text: &Rope, version: u64, head: usize, end: usize) {
        if end <= head || head >= text.len_lines() {
            return;
        }
        let end = end.min(text.len_lines() - 1);
        self.spans
            .push((text.line_to_char(head), text.line_to_char(end)));
        self.rebuild(text, version);
    }

    /// Unfold whatever is folded at `line` — the fold it heads, or the fold
    /// that hides it. `true` when something was actually unfolded.
    pub fn unfold(&mut self, text: &Rope, version: u64, line: usize) -> bool {
        let head = match self.fold_at(line) {
            Some(_) => Some(line),
            None => self.covering(line).map(|r| r.head),
        };
        let Some(head) = head else { return false };
        self.rows.retain(|r| r.head != head);
        self.write_back(text, version);
        true
    }

    pub fn clear(&mut self) {
        self.spans.clear();
        self.rows.clear();
        self.hidden = 0;
    }

    /// Fold every one of these heads, working the extent of each out from the
    /// text. What a restored session and Fold All both arrive as.
    pub fn set_heads(&mut self, text: &Rope, version: u64, tab_width: usize, heads: &[usize]) {
        self.clear();
        for head in heads {
            if let Some(end) = extent(text, tab_width, *head) {
                self.spans
                    .push((text.line_to_char(*head), text.line_to_char(end)));
            }
        }
        self.rebuild(text, version);
    }

    /// The text changed under these folds: move them with it, exactly as the
    /// carets move. Cheap and common cases first — nothing folded, or nothing
    /// to move.
    pub fn edited(&mut self, edits: &[Edit], text: &Rope, version: u64) {
        if self.spans.is_empty() {
            self.version = version;
            return;
        }
        for (head, end) in self.spans.iter_mut() {
            *head = super::document::map_position(*head, edits);
            *end = super::document::map_position(*end, edits);
        }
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
        for (head, end) in self.spans.iter_mut() {
            *head = reload.map(*head);
            *end = reload.map(*end);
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
        let mut spans: Vec<(usize, usize)> = self
            .spans
            .iter()
            .map(|(head, end)| {
                (
                    text.char_to_line((*head).min(len)),
                    text.char_to_line((*end).min(len)),
                )
            })
            // A fold whose lines were edited away hides nothing.
            .filter(|(head, end)| end > head)
            .collect();
        spans.sort_unstable();

        self.rows.clear();
        self.hidden = 0;
        for (head, end) in spans {
            // Inside the fold above it: that one already hides this head, so
            // there is nothing here to fold and nothing to point at. The outer
            // fold grows if this one reached further.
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
            });
        }
        self.total(text);
        self.write_spans(text);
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
            row.from = text.line_to_char((row.head + 1).min(lines - 1));
            row.to = if row.end + 1 < lines {
                text.line_to_char(row.end + 1)
            } else {
                len
            };
        }
    }

    /// After a change made in line terms, put the anchors back where the rows
    /// say they are. Anchors are line starts, so the round trip is exact and
    /// the two halves cannot drift apart.
    fn write_spans(&mut self, text: &Rope) {
        self.spans = self
            .rows
            .iter()
            .map(|r| (text.line_to_char(r.head), text.line_to_char(r.end)))
            .collect();
    }

    /// A row was removed by hand: the totals and the anchors follow it.
    fn write_back(&mut self, text: &Rope, version: u64) {
        self.version = version;
        self.total(text);
        self.write_spans(text);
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

    /// The fold hiding one character, if one is. The same question
    /// [`Folds::heads_hiding`] answers for a list, as a binary search for the
    /// one caller that has a single offset to ask about.
    pub fn head_hiding(&self, pos: usize) -> Option<usize> {
        if self.rows.is_empty() {
            return None;
        }
        let at = self.rows.partition_point(|r| r.to <= pos);
        self.rows.get(at).filter(|r| pos >= r.from).map(|r| r.head)
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: &str = "fn a() {\n    one();\n    two();\n}\n\nfn b() {\n    three();\n}\n";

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

    #[test]
    fn a_line_with_nothing_under_it_folds_nothing() {
        let text = rope();
        assert!(!foldable(&text, 4, 1));
        assert_eq!(extent(&text, 4, 1), None);
        assert_eq!(extent(&text, 4, 3), None);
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

    #[test]
    fn a_fold_inside_a_fold_is_the_outer_one() {
        let text = Rope::from_str("a\n  b\n    c\n    d\n  e\nf\n");
        let mut folds = Folds::default();
        folds.fold(&text, 1, 0, 4);
        folds.fold(&text, 1, 1, 3);
        assert_eq!(folds.heads(), vec![0]);
        assert_eq!(folds.visible_lines(7), 3);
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
}
