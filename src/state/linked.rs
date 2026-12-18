//! A tab of find-in-files results whose lines *are* the lines of the files they
//! came from.
//!
//! The tab's text is a derived view: a head line, then per file a header and
//! the excerpts the search found, each excerpt a run of whole lines. An excerpt
//! of a file that is open is linked to its document (`Src::Linked`), and from
//! then on the document is the only truth: an edit typed in the tab is mapped
//! to the document and applied there, and every edit to the document — typed in
//! its own tab, undone, reloaded from disk — is mapped back onto the tab. The
//! tab never writes its own text except through that mapping, so the two cannot
//! disagree and there is nothing to write back or to conflict.
//!
//! An excerpt of a file that is not open shows the lines as the search read
//! them and cannot be edited until the file is opened (`AppState` opens it, in
//! a view no tab shows, as soon as a caret goes there).
//!
//! Every lookup is a binary search over a prefix-sum tree of the blocks, so the
//! cost of an edit is logarithmic in the number of excerpts and linear only in
//! the excerpts of the one document it touched.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ropey::Rope;

use super::document::{DocId, Edit};
use super::found::{Asked, FileHits};
use super::needle::{content_range, Pattern};
use super::tab::{Caret, TabId};

/// Steps of a results tab's own undo; the documents keep theirs.
const MAX_STEPS: usize = 4096;

/// The line between two excerpts of one file that are not next to each other.
const GAP: &str = "..";

/// Where an excerpt's lines live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    /// The file is not open: the block is what the search read, from this line.
    Unlinked { line: usize },
    /// The block is `start..end` of `doc`: whole lines, the last one's
    /// terminator left out.
    Linked { doc: DocId, start: usize, end: usize },
}

#[derive(Clone, Debug)]
struct Excerpt {
    path: PathBuf,
    src: Src,
    /// Characters between the previous block (or the start of the tab) and
    /// this one: the head, a blank line and a header, or a gap line.
    gap: usize,
    /// Characters of the block.
    len: usize,
    /// An edit crossed one of its ends; its block is derived again from the
    /// document once the edits of that operation have all been mapped.
    stale: bool,
}

/// Why an edit in the tab was not passed on.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// It touches a header, a gap or the head: text that is not a file's.
    Outside,
    /// It lands in excerpts of files that are not open yet.
    Closed(Vec<PathBuf>),
}

/// One edit made through the tab, as the documents recorded it: the state each
/// was in before and after, which is how undo knows the step is still on top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Took {
    pub doc: DocId,
    pub was: u64,
    pub now: u64,
}

#[derive(Clone, Debug)]
pub struct Step {
    pub docs: Vec<Took>,
    pub before: Vec<Caret>,
    pub after: Vec<Caret>,
}

/// Prefix sums over the excerpts' `gap + len`, grown at the end only.
#[derive(Clone, Debug, Default)]
struct Sums {
    tree: Vec<usize>,
}

fn lowbit(k: usize) -> usize {
    k.isolate_lowest_one()
}

impl Sums {
    fn push(&mut self, value: usize) {
        let k = self.tree.len() + 1;
        let stop = k - lowbit(k);
        let mut sum = value;
        let mut j = k - 1;
        while j > stop {
            sum += self.tree[j - 1];
            j -= lowbit(j);
        }
        self.tree.push(sum);
    }

    fn add(&mut self, index: usize, delta: isize) {
        let mut k = index + 1;
        while k <= self.tree.len() {
            self.tree[k - 1] = self.tree[k - 1].wrapping_add_signed(delta);
            k += lowbit(k);
        }
    }

    /// The sum of the first `count` values.
    fn prefix(&self, count: usize) -> usize {
        let mut k = count.min(self.tree.len());
        let mut sum = 0;
        while k > 0 {
            sum += self.tree[k - 1];
            k -= lowbit(k);
        }
        sum
    }

    /// The largest `count` whose prefix is at most `x`. Every value is
    /// positive, so the prefixes strictly grow.
    fn below(&self, x: usize) -> usize {
        let n = self.tree.len();
        let mut step = if n == 0 { 0 } else { 1 << (usize::BITS - 1 - n.leading_zeros()) };
        let (mut at, mut left) = (0, x);
        while step > 0 {
            if at + step <= n && self.tree[at + step - 1] <= left {
                at += step;
                left -= self.tree[at - 1];
            }
            step >>= 1;
        }
        at
    }
}

/// The excerpts of one results tab, and the step history of edits made in it.
#[derive(Debug)]
pub struct Linked {
    pub asked: Asked,
    /// `asked`, compiled: what the tab's matches are marked with and what
    /// Replace All replaces.
    pub pattern: Pattern,
    head: String,
    excerpts: Vec<Excerpt>,
    sums: Sums,
    /// The excerpts of each linked document, and of each file, in order.
    by_doc: HashMap<DocId, Vec<usize>>,
    by_path: HashMap<PathBuf, Vec<usize>>,
    /// Files this tab has asked to open, so a caret resting in one that will
    /// not open does not ask again on every keystroke.
    pub requested: HashSet<PathBuf>,
    /// The views no tab shows that keep each linked document open while this
    /// tab is showing it, and save it when the tab is saved.
    pub views: HashMap<DocId, TabId>,
    /// The highest line number the search reported, for the gutter's width.
    widest: usize,
    pub undo: Vec<Step>,
    pub redo: Vec<Step>,
    /// Replace All, asked from this view's row, is waiting for files to open.
    pub replacing: Option<TabId>,
}

impl Linked {
    /// `head` is the text the tab already holds, which the first block follows.
    pub fn new(asked: Asked, pattern: Pattern, head: String) -> Linked {
        Linked {
            asked,
            pattern,
            head,
            excerpts: Vec::new(),
            sums: Sums::default(),
            by_doc: HashMap::new(),
            by_path: HashMap::new(),
            requested: HashSet::new(),
            views: HashMap::new(),
            widest: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            replacing: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.excerpts.is_empty()
    }

    pub fn widest(&self) -> usize {
        self.widest
    }

    /// Where block `index` starts and ends in the tab.
    fn block(&self, index: usize) -> (usize, usize) {
        let x = &self.excerpts[index];
        let start = self.sums.prefix(index) + x.gap;
        (start, start + x.len)
    }

    /// The tab's text before the separator in front of `index`.
    fn gap_text(&self, index: usize) -> String {
        let x = &self.excerpts[index];
        let first_of_file = index == 0 || self.excerpts[index - 1].path != x.path;
        match (index, first_of_file) {
            (0, _) => format!("{}\n{}:\n", self.head, x.path.display()),
            (_, true) => format!("\n\n{}:\n", x.path.display()),
            (_, false) => format!("\n{GAP}\n"),
        }
    }

    /// One file's hits, as text to append to the tab: each run of
    /// consecutive lines is an excerpt.
    pub fn append(&mut self, hits: &FileHits) -> String {
        let mut out = String::new();
        let mut runs: Vec<(usize, Vec<&str>)> = Vec::new();
        for line in &hits.lines {
            match runs.last_mut() {
                Some((first, lines)) if *first + lines.len() == line.line => lines.push(&line.text),
                _ => runs.push((line.line, vec![&line.text])),
            }
            self.widest = self.widest.max(line.line + 1);
        }
        for (first, lines) in runs {
            let text = lines.join("\n");
            let index = self.excerpts.len();
            self.excerpts.push(Excerpt {
                path: hits.path.clone(),
                src: Src::Unlinked { line: first },
                gap: 0,
                len: text.chars().count(),
                stale: false,
            });
            let gap = self.gap_text(index);
            let gap_chars = gap.chars().count();
            // The head is in the tab already; it is counted, not written.
            let written = match index {
                0 => &gap[self.head.len()..],
                _ => &gap[..],
            };
            out.push_str(written);
            out.push_str(&text);
            self.excerpts[index].gap = gap_chars;
            self.sums.push(gap_chars + self.excerpts[index].len);
            self.by_path.entry(hits.path.clone()).or_default().push(index);
        }
        out
    }

    /// The excerpt whose block holds `from..to`, both ends inclusive.
    fn locate(&self, from: usize, to: usize) -> Option<usize> {
        let n = self.excerpts.len();
        let k = self.sums.below(from);
        let index = match k < n {
            true if from >= self.sums.prefix(k) + self.excerpts[k].gap => k,
            _ if k > 0 && from == self.sums.prefix(k) => k - 1,
            _ => return None,
        };
        let (start, end) = self.block(index);
        (from >= start && to <= end).then_some(index)
    }

    fn resize(&mut self, index: usize, delta: isize) {
        let x = &mut self.excerpts[index];
        x.len = x.len.wrapping_add_signed(delta);
        self.sums.add(index, delta);
        if let Src::Linked { end, .. } = &mut x.src {
            *end = end.wrapping_add_signed(delta);
        }
    }

    /// Where each of a run of edits to the tab lands — which excerpt, and how
    /// far into its block — in the order they were applied, or why they may
    /// not be passed on. Nothing about the table changes either way.
    pub fn plan(&mut self, edits: &[Edit]) -> Result<Vec<(DocId, usize, usize)>, Refused> {
        let mut out = Vec::with_capacity(edits.len());
        let mut moved: Vec<(usize, isize)> = Vec::with_capacity(edits.len());
        let mut closed: Vec<PathBuf> = Vec::new();
        let mut outside = false;
        for edit in edits {
            let removed = edit.removed.chars().count();
            let Some(index) = self.locate(edit.start, edit.start + removed) else {
                outside = true;
                break;
            };
            let at = edit.start - self.block(index).0;
            match self.excerpts[index].src {
                Src::Linked { doc, .. } => out.push((doc, index, at)),
                Src::Unlinked { .. } => closed.push(self.excerpts[index].path.clone()),
            }
            let delta = edit.inserted.chars().count() as isize - removed as isize;
            self.excerpts[index].len = self.excerpts[index].len.wrapping_add_signed(delta);
            self.sums.add(index, delta);
            moved.push((index, delta));
        }
        for (index, delta) in moved.into_iter().rev() {
            self.excerpts[index].len = self.excerpts[index].len.wrapping_add_signed(-delta);
            self.sums.add(index, -delta);
        }
        if outside {
            return Err(Refused::Outside);
        }
        if !closed.is_empty() {
            closed.dedup();
            return Err(Refused::Closed(closed));
        }
        Ok(out)
    }

    /// Whether `from..to` lies inside one block.
    pub fn holds(&self, (from, to): (usize, usize)) -> bool {
        self.locate(from, to).is_some()
    }

    /// Where `at` characters into block `index` is in its document.
    pub fn source_of(&self, index: usize, at: usize) -> Option<usize> {
        match self.excerpts.get(index)?.src {
            Src::Linked { start, .. } => Some(start + at),
            Src::Unlinked { .. } => None,
        }
    }

    /// The document and character a position in the tab stands for.
    pub fn to_source(&self, pos: usize) -> Option<(DocId, usize)> {
        let index = self.locate(pos, pos)?;
        match self.excerpts[index].src {
            Src::Linked { doc, start, .. } => Some((doc, start + pos - self.block(index).0)),
            Src::Unlinked { .. } => None,
        }
    }

    /// The excerpt a line of the tab is in, and how many lines into its block.
    pub fn line_in(&self, tab: &Rope, line: usize) -> Option<(usize, usize)> {
        if line >= tab.len_lines() {
            return None;
        }
        let index = self.locate(tab.line_to_char(line), tab.line_to_char(line))?;
        let first = tab.char_to_line(self.block(index).0);
        Some((index, line - first))
    }

    /// The file and the line of it a line of the tab shows. A header or a gap
    /// stands for the first line of the block after it.
    pub fn place(&self, tab: &Rope, line: usize, text_of: impl Fn(DocId) -> Option<Rope>) -> Option<(PathBuf, usize)> {
        let (index, down) = match self.line_in(tab, line) {
            Some(found) => found,
            None => {
                let pos = tab.line_to_char(line.min(tab.len_lines().saturating_sub(1)));
                let next = self.sums.below(pos);
                (next < self.excerpts.len()).then_some((next, 0))?
            }
        };
        Some((self.excerpts[index].path.clone(), self.first_line(index, &text_of)? + down))
    }

    /// The line of its file block `index` starts on.
    pub fn first_line(&self, index: usize, text_of: &impl Fn(DocId) -> Option<Rope>) -> Option<usize> {
        match self.excerpts.get(index)?.src {
            Src::Unlinked { line } => Some(line),
            Src::Linked { doc, start, .. } => {
                let text = text_of(doc)?;
                Some(text.char_to_line(start.min(text.len_chars())))
            }
        }
    }

    /// The documents excerpts are linked to.
    pub fn docs(&self) -> impl Iterator<Item = DocId> + '_ {
        self.by_doc.keys().copied()
    }

    pub fn links(&self, doc: DocId) -> bool {
        self.by_doc.contains_key(&doc)
    }

    /// Paths with an excerpt not yet linked, among the excerpts the carets
    /// are in.
    pub fn closed_under(&self, carets: &[Caret]) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for caret in carets {
            let (from, to) = caret.range();
            for pos in [from, to] {
                if let Some(index) = self.locate(pos, pos)
                    && matches!(self.excerpts[index].src, Src::Unlinked { .. })
                    && out.last() != Some(&self.excerpts[index].path)
                {
                    out.push(self.excerpts[index].path.clone());
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// Every path with an excerpt not yet linked.
    pub fn closed(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .excerpts
            .iter()
            .filter(|x| matches!(x.src, Src::Unlinked { .. }))
            .map(|x| x.path.clone())
            .collect();
        out.dedup();
        out
    }

    /// Whether an excerpt of `path` is waiting for its file to open.
    pub fn waits_for(&self, path: &Path) -> bool {
        self.by_path
            .get(path)
            .is_some_and(|indices| indices.iter().any(|&i| matches!(self.excerpts[i].src, Src::Unlinked { .. })))
    }

    /// Link every excerpt of `path` to `doc`, whose text is `text`. Returns
    /// the edits that turn each block into what the document holds, in the
    /// order to apply them.
    pub fn link(&mut self, doc: DocId, path: &Path, text: &Rope, tab: &Rope) -> Vec<Edit> {
        let indices: Vec<usize> = self
            .by_path
            .get(path)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&i| matches!(self.excerpts[i].src, Src::Unlinked { .. }))
            .collect();
        let mut out = Vec::new();
        // Back to front, so each edit leaves the blocks before it where they were.
        for &index in indices.iter().rev() {
            let Src::Unlinked { line } = self.excerpts[index].src else { continue };
            let (start, end) = self.block(index);
            let lines = tab.slice(start..end).len_lines();
            let last_line = text.len_lines().saturating_sub(1);
            let first = line.min(last_line);
            let last = (line + lines - 1).min(last_line);
            let from = text.line_to_char(first);
            let to = content_range(text, last).1.max(from);
            self.excerpts[index].src = Src::Linked { doc, start: from, end: to };
            out.extend(self.rewrite(index, from, to, text, tab));
        }
        let entry = self.by_doc.entry(doc).or_default();
        entry.extend(indices);
        entry.sort_unstable();
        entry.dedup();
        out
    }

    /// The edit that makes block `index` say `text[from..to]`: only the part
    /// that differs, so carets in the rest of it stay put.
    fn rewrite(&mut self, index: usize, from: usize, to: usize, text: &Rope, tab: &Rope) -> Option<Edit> {
        let (start, end) = self.block(index);
        let old = tab.slice(start..end);
        let new = text.slice(from..to);
        let same_front = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).count();
        let (old_len, new_len) = (old.len_chars(), new.len_chars());
        let room = old_len.min(new_len) - same_front;
        let same_back = (0..room)
            .take_while(|k| old.char(old_len - 1 - k) == new.char(new_len - 1 - k))
            .count();
        let removed: String = old.slice(same_front..old_len - same_back).chars().collect();
        let inserted: String = new.slice(same_front..new_len - same_back).chars().collect();
        let x = &mut self.excerpts[index];
        let delta = new_len as isize - old_len as isize;
        x.len = new_len;
        self.sums.add(index, delta);
        (!removed.is_empty() || !inserted.is_empty()).then(|| Edit { start: start + same_front, removed, inserted })
    }

    /// Map one edit made to `doc` onto the tab. Returns the edits to apply to
    /// the tab, in order: one for an edit inside an excerpt. An edit across an
    /// excerpt's end only moves that end; [`Linked::settle`] derives the block
    /// again once the operation's edits have all been mapped.
    pub fn source_edit(&mut self, doc: DocId, edit: &Edit) -> Vec<Edit> {
        let Some(indices) = self.by_doc.get(&doc).cloned() else {
            return Vec::new();
        };
        let a = edit.start;
        let b = a + edit.removed.chars().count();
        let inserted = edit.inserted.chars().count();
        let delta = inserted as isize - (b - a) as isize;
        let mut out = Vec::new();
        for index in indices {
            let Src::Linked { start, end, .. } = self.excerpts[index].src else { continue };
            if !self.excerpts[index].stale && b < start {
                self.excerpts[index].src = Src::Linked { doc, start: start.wrapping_add_signed(delta), end: end.wrapping_add_signed(delta) };
            } else if !self.excerpts[index].stale && a > end {
            } else if !self.excerpts[index].stale && a >= start && b <= end {
                let at = self.block(index).0 + (a - start);
                self.resize(index, delta);
                out.push(Edit { start: at, removed: edit.removed.clone(), inserted: edit.inserted.clone() });
            } else {
                let map = |pos: usize, right: bool| match pos {
                    p if p < a || (p == a && !right) => p,
                    p if p >= b => p.wrapping_add_signed(delta),
                    _ if right => a + inserted,
                    _ => a,
                };
                self.excerpts[index].src = Src::Linked { doc, start: map(start, false), end: map(end, true) };
                self.excerpts[index].stale = true;
            }
        }
        out
    }

    /// Derive again the blocks of `doc` an edit crossed the ends of, from what
    /// the document now holds: whole lines, from the line its start is on to
    /// the end of the line its end is on.
    pub fn settle(&mut self, doc: DocId, text: &Rope, tab: &Rope) -> Vec<Edit> {
        let Some(indices) = self.by_doc.get(&doc).cloned() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for index in indices.into_iter().rev() {
            if !self.excerpts[index].stale {
                continue;
            }
            self.excerpts[index].stale = false;
            let Src::Linked { start, end, .. } = self.excerpts[index].src else { continue };
            let len = text.len_chars();
            let first = text.char_to_line(start.min(len));
            let from = text.line_to_char(first);
            let last = text.char_to_line(end.min(len).max(from));
            let to = content_range(text, last).1.max(from);
            self.excerpts[index].src = Src::Linked { doc, start: from, end: to };
            out.extend(self.rewrite(index, from, to, text, tab));
        }
        out
    }

    /// The document is going: its excerpts keep the text they show, as lines
    /// of a file nothing has open.
    pub fn unlink(&mut self, doc: DocId, text: &Rope) {
        for index in self.by_doc.remove(&doc).unwrap_or_default() {
            if let Src::Linked { start, .. } = self.excerpts[index].src {
                self.excerpts[index].src = Src::Unlinked { line: text.char_to_line(start.min(text.len_chars())) };
                self.excerpts[index].stale = false;
            }
        }
        self.views.remove(&doc);
    }

    /// Files moved: excerpts follow, and so do the headers naming them.
    /// Returns the edits to the tab, in the order to apply them.
    pub fn moved(&mut self, moved: &impl Fn(&Path) -> Option<PathBuf>, tab: &Rope) -> Vec<Edit> {
        let mut renamed = Vec::new();
        for (index, x) in self.excerpts.iter_mut().enumerate() {
            if let Some(new) = moved(&x.path) {
                x.path = new;
                renamed.push(index);
            }
        }
        if !renamed.is_empty() {
            self.by_path.clear();
            for (index, x) in self.excerpts.iter().enumerate() {
                self.by_path.entry(x.path.clone()).or_default().push(index);
            }
        }
        let mut out = Vec::new();
        for index in renamed.into_iter().rev() {
            if index > 0 && self.excerpts[index - 1].path == self.excerpts[index].path {
                continue;
            }
            let from = self.sums.prefix(index);
            let old_gap = self.excerpts[index].gap;
            let new = self.gap_text(index);
            let new_gap = new.chars().count();
            let removed: String = tab.slice(from..from + old_gap).chars().collect();
            self.excerpts[index].gap = new_gap;
            self.sums.add(index, new_gap as isize - old_gap as isize);
            out.push(Edit { start: from, removed, inserted: new });
        }
        out
    }

    /// Every linked block, as its document and range there, for Replace All.
    pub fn blocks(&self) -> Vec<(DocId, usize, usize)> {
        self.excerpts
            .iter()
            .filter_map(|x| match x.src {
                Src::Linked { doc, start, end } => Some((doc, start, end)),
                Src::Unlinked { .. } => None,
            })
            .collect()
    }

    /// Line runs of the tab with what colours each: `None` for the head, the
    /// headers and the gaps, a file's path for its blocks. Only the runs that
    /// touch `first..last`.
    pub fn runs(&self, tab: &Rope, first: usize, last: usize) -> Vec<(usize, usize, Option<&Path>)> {
        let mut out = Vec::new();
        let lines = tab.len_lines();
        let mut line = first.min(lines);
        while line < last.min(lines) {
            let pos = tab.line_to_char(line);
            let index = match self.locate(pos, pos) {
                Some(index) => index,
                None => {
                    let next = self.sums.below(pos);
                    let end = match next < self.excerpts.len() {
                        true => tab.char_to_line(self.block(next).0),
                        false => lines,
                    };
                    let end = end.max(line + 1);
                    out.push((line, end, None));
                    line = end;
                    continue;
                }
            };
            let (start, end) = self.block(index);
            let (from, to) = (tab.char_to_line(start), tab.char_to_line(end) + 1);
            out.push((from, to, Some(self.excerpts[index].path.as_path())));
            line = to.max(line + 1);
        }
        out
    }

    /// Record a step made through the tab. A document whose transaction only
    /// grew one an earlier step holds (`joined`: the document, its state
    /// before and after) is that step's, and the step joins the top one when
    /// nothing else is left in it.
    pub fn record(&mut self, mut step: Step, joined: &[(DocId, u64, u64)]) {
        self.redo.clear();
        let mut grown_top = false;
        for &(doc, was, now) in joined {
            let depth = self.undo.len();
            for (at, older) in self.undo.iter_mut().enumerate().rev() {
                if let Some(took) = older.docs.iter_mut().find(|t| t.doc == doc && t.now == was) {
                    took.now = now;
                    step.docs.retain(|t| t.doc != doc);
                    grown_top |= at + 1 == depth;
                    break;
                }
            }
        }
        if step.docs.is_empty() {
            if let Some(top) = self.undo.last_mut().filter(|_| grown_top) {
                top.after = step.after;
            }
            return;
        }
        self.undo.push(step);
        if self.undo.len() > MAX_STEPS {
            self.undo.remove(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::found::Line;

    fn asked() -> Asked {
        Asked { query: "x".into(), regex: false, case: false, whole_word: false, roots: Vec::new() }
    }

    fn table(head: &str) -> Linked {
        Linked::new(asked(), Pattern::new("x", false, false, false, " ").unwrap(), head.into())
    }

    fn hits(path: &str, lines: &[(usize, &str)]) -> FileHits {
        FileHits {
            path: PathBuf::from(path),
            lines: lines.iter().map(|&(line, text)| Line { line, text: text.into(), col: Some(0) }).collect(),
            matches: lines.len(),
        }
    }

    fn apply(text: &mut Rope, edits: &[Edit]) {
        for e in edits {
            let n = e.removed.chars().count();
            assert_eq!(text.slice(e.start..e.start + n).to_string(), e.removed, "an edit removes what is there");
            text.remove(e.start..e.start + n);
            text.insert(e.start, &e.inserted);
        }
    }

    #[test]
    fn the_sums_find_what_they_hold() {
        let mut sums = Sums::default();
        for v in [3, 1, 4, 1, 5, 9, 2, 6] {
            sums.push(v);
        }
        assert_eq!(sums.prefix(0), 0);
        assert_eq!(sums.prefix(3), 8);
        assert_eq!(sums.prefix(8), 31);
        assert_eq!(sums.below(0), 0);
        assert_eq!(sums.below(7), 2);
        assert_eq!(sums.below(8), 3);
        assert_eq!(sums.below(100), 8);
        sums.add(1, 10);
        assert_eq!(sums.prefix(2), 14);
        assert_eq!(sums.below(13), 1);
    }

    /// Runs of consecutive lines are one excerpt; a gap between two of one
    /// file is a line of its own; each block is found where it was written.
    #[test]
    fn the_tab_is_laid_out_and_found_again() {
        let head = "Searching\n";
        let mut linked = table(head);
        let mut tab = Rope::from_str(head);
        let more = linked.append(&hits("/p/a.rs", &[(0, "one"), (1, "two"), (9, "ten")]));
        tab.insert(tab.len_chars(), &more);
        let more = linked.append(&hits("/p/b.rs", &[(4, "five")]));
        tab.insert(tab.len_chars(), &more);
        assert_eq!(tab.to_string(), "Searching\n\n/p/a.rs:\none\ntwo\n..\nten\n\n/p/b.rs:\nfive");
        for index in 0..3 {
            let (start, end) = linked.block(index);
            assert_eq!(linked.locate(start, end), Some(index));
        }
        let header = tab.line_to_char(2);
        assert_eq!(linked.locate(header, header), None, "a header is not a block");
        assert_eq!(linked.line_in(&tab, 4), Some((0, 1)));
        assert_eq!(linked.place(&tab, 5, |_| None), Some((PathBuf::from("/p/a.rs"), 9)));
        assert_eq!(linked.place(&tab, 7, |_| None), Some((PathBuf::from("/p/b.rs"), 4)), "a header opens its first line");
    }

    /// Linking makes each block what the document holds; an edit in the
    /// document lands in the block, and one across its end derives it again.
    #[test]
    fn a_linked_block_follows_its_document() {
        let mut docs: slotmap::SlotMap<DocId, ()> = slotmap::SlotMap::with_key();
        let doc = docs.insert(());
        let mut linked = table("S\n");
        let mut tab = Rope::from_str("S\n");
        let more = linked.append(&hits("/p/a.rs", &[(1, "b"), (3, "d")]));
        tab.insert(tab.len_chars(), &more);
        let mut text = Rope::from_str("a\nB\nc\nD\ne\n");
        let edits = linked.link(doc, Path::new("/p/a.rs"), &text, &tab);
        apply(&mut tab, &edits);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\nB\n..\nD");

        // Typed inside the second line's block.
        let edit = Edit { start: text.line_to_char(3) + 1, removed: String::new(), inserted: "!".into() };
        apply(&mut text, std::slice::from_ref(&edit));
        let mapped = linked.source_edit(doc, &edit);
        apply(&mut tab, &mapped);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\nB\n..\nD!");

        // A line break joined away above the first block: its line is now
        // the one it was joined onto, whole.
        let edit = Edit { start: 1, removed: "\n".into(), inserted: String::new() };
        apply(&mut text, std::slice::from_ref(&edit));
        let mut mapped = linked.source_edit(doc, &edit);
        assert!(mapped.is_empty());
        mapped.extend(linked.settle(doc, &text, &tab));
        apply(&mut tab, &mapped);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\naB\n..\nD!");
        assert_eq!(text.to_string(), "aB\nc\nD!\ne\n");
        assert_eq!(linked.to_source(tab.len_chars()), Some((doc, text.line_to_char(2) + 2)));
    }

    /// An edit typed in the tab is mapped to its document, and one that
    /// touches a header or lands in a file nobody has open is refused.
    #[test]
    fn edits_in_the_tab_are_planned_or_refused() {
        let mut docs: slotmap::SlotMap<DocId, ()> = slotmap::SlotMap::with_key();
        let doc = docs.insert(());
        let mut linked = table("S\n");
        let mut tab = Rope::from_str("S\n");
        let more = linked.append(&hits("/p/a.rs", &[(0, "one")]));
        tab.insert(tab.len_chars(), &more);
        let more = linked.append(&hits("/p/b.rs", &[(0, "two")]));
        tab.insert(tab.len_chars(), &more);
        let text = Rope::from_str("one\n");
        let edits = linked.link(doc, Path::new("/p/a.rs"), &text, &tab);
        apply(&mut tab, &edits);
        let (start, end) = linked.block(0);
        let typed = vec![
            Edit { start, removed: String::new(), inserted: "x".into() },
            Edit { start: end + 1, removed: String::new(), inserted: "y".into() },
        ];
        assert_eq!(linked.plan(&typed), Ok(vec![(doc, 0, 0), (doc, 0, 4)]));
        let header = Edit { start: start - 1, removed: "\n".into(), inserted: String::new() };
        assert_eq!(linked.plan(&[header]), Err(Refused::Outside));
        let (other, _) = linked.block(1);
        let closed = Edit { start: other, removed: String::new(), inserted: "z".into() };
        assert_eq!(linked.plan(&[closed]), Err(Refused::Closed(vec![PathBuf::from("/p/b.rs")])));
        assert_eq!(linked.block(0), (start, end), "planning leaves the table as it was");
    }
}
