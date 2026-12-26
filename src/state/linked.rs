//! A tab of find-in-files results whose lines *are* the lines of the files they
//! came from.
//!
//! The tab's text is a derived view: how much was found, then per file a header and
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
//! Every lookup is a binary search over prefix sums — of the blocks in the tab,
//! and of the shifts edits made in each document — so an edit costs the log of
//! the excerpts, plus the ones it touches.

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
    /// The block is a range of `doc`: whole lines, the last one's terminator
    /// left out. Where, is the `slot`-th entry of the `run`-th of that
    /// document's [`Links`].
    Linked { doc: DocId, run: usize, slot: usize },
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
    /// Whether the separator in front of it names its file: the first excerpt
    /// of each file the walk reported.
    heads: bool,
    /// The first excerpt of the listing it is in: the walk reports a file
    /// once per folder searched that holds it.
    listing: usize,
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

/// A step of the tab's undo: what each file recorded, and where the carets
/// were in the files, which is where undo puts them back — the tab's own
/// offsets move whenever any file shown above them does.
#[derive(Clone, Debug)]
pub struct Step {
    pub docs: Vec<Took>,
    pub before: Vec<(DocId, Caret)>,
    pub after: Vec<(DocId, Caret)>,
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

/// Prefix sums of signed shifts: adding at one slot moves every slot from it
/// on, which is what an edit does to everything after it in a file.
#[derive(Clone, Debug, Default)]
struct Shifts {
    tree: Vec<isize>,
}

impl Shifts {
    fn zeros(n: usize) -> Shifts {
        Shifts { tree: vec![0; n] }
    }

    fn add(&mut self, slot: usize, delta: isize) {
        let mut k = slot + 1;
        while k <= self.tree.len() {
            self.tree[k - 1] += delta;
            k += lowbit(k);
        }
    }

    /// The shift `slot` is under: everything added at it or before it.
    fn at(&self, slot: usize) -> isize {
        let mut k = (slot + 1).min(self.tree.len());
        let mut sum = 0;
        while k > 0 {
            sum += self.tree[k - 1];
            k -= lowbit(k);
        }
        sum
    }
}

/// A run of the tab's lines, `start..end`, and the file whose lines they are
/// — with its document, when it is open — or `None` for the tab's own lines.
pub type Run<'a> = (usize, usize, Option<(&'a Path, Option<DocId>)>);

/// The excerpts of one listing of a document, in the order they are in it,
/// and where each is. One per listing: within one, starts and ends both stay
/// in order through every edit, which is what lets a lookup stop at the first
/// that ends short of an edit; two listings linked at different times need
/// not agree.
///
/// Positions are kept less the shift in front of them, so an edit moves every
/// excerpt after it with one addition rather than one per excerpt.
#[derive(Clone, Debug, Default)]
struct Links {
    indices: Vec<usize>,
    starts: Vec<isize>,
    ends: Vec<isize>,
    shift: Shifts,
    /// Slots an edit crossed an end of: their blocks are derived again from
    /// the document once the edits of that operation have all been mapped.
    stale: Vec<usize>,
    crossed: Vec<bool>,
}

impl Links {
    fn of(spans: Vec<(usize, usize, usize)>) -> Links {
        let n = spans.len();
        Links {
            indices: spans.iter().map(|s| s.0).collect(),
            starts: spans.iter().map(|s| s.1 as isize).collect(),
            ends: spans.iter().map(|s| s.2 as isize).collect(),
            shift: Shifts::zeros(n),
            stale: Vec::new(),
            crossed: vec![false; n],
        }
    }

    fn span(&self, slot: usize) -> (usize, usize) {
        let shift = self.shift.at(slot);
        ((self.starts[slot] + shift).max(0) as usize, (self.ends[slot] + shift).max(0) as usize)
    }

    fn set(&mut self, slot: usize, start: usize, end: usize) {
        let shift = self.shift.at(slot);
        self.starts[slot] = start as isize - shift;
        self.ends[slot] = end as isize - shift;
    }

    fn mark(&mut self, slot: usize) {
        if !std::mem::replace(&mut self.crossed[slot], true) {
            self.stale.push(slot);
        }
    }

    fn is_stale(&self, slot: usize) -> bool {
        self.crossed[slot]
    }

    /// The first slot that starts past `pos`.
    fn past(&self, pos: usize) -> usize {
        let (mut lo, mut hi) = (0, self.indices.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.span(mid).0 > pos {
                true => hi = mid,
                false => lo = mid + 1,
            }
        }
        lo
    }

    /// Carry the excerpts over an edit of `a..b` that inserted `inserted`
    /// characters: those it falls inside are pushed onto `inside` with where
    /// they started, those it crosses an end of are marked stale.
    fn follow(&mut self, a: usize, b: usize, inserted: usize, inside: &mut Vec<(usize, usize)>) {
        let delta = inserted as isize - (b - a) as isize;
        // The first excerpt that starts past the edit: it and every one after
        // it only move.
        let after = self.past(b);
        // The ones before it that reach the edit, back to the first that ends
        // short of it.
        let mut touched = Vec::new();
        let mut slot = after;
        while slot > 0 && self.span(slot - 1).1 >= a {
            slot -= 1;
            touched.push(slot);
        }
        if after < self.indices.len() {
            self.shift.add(after, delta);
        }
        for &slot in touched.iter().rev() {
            let (start, end) = self.span(slot);
            if !self.is_stale(slot) && a >= start && b <= end {
                self.set(slot, start, end.wrapping_add_signed(delta));
                inside.push((self.indices[slot], start));
            } else {
                // A place inside what was replaced keeps its distance from
                // the end of it: a file rewritten on disk arrives as one
                // splice from the first difference to the last, and lines
                // added above an excerpt must not pull it up to the top.
                let map = |pos: usize, right: bool| match pos {
                    p if p < a || (p == a && !right) => p,
                    p if p >= b => p.wrapping_add_signed(delta),
                    p => (p as isize + delta).clamp(a as isize, (a + inserted) as isize) as usize,
                };
                self.set(slot, map(start, false), map(end, true));
                self.mark(slot);
            }
        }
    }

    /// Derive the stale slots again as whole lines of `text`, pushing each
    /// one's excerpt and new range onto `spans`.
    fn settle(&mut self, text: &Rope, spans: &mut Vec<(usize, usize, usize)>) {
        let len = text.len_chars();
        for slot in std::mem::take(&mut self.stale) {
            self.crossed[slot] = false;
            let (start, end) = self.span(slot);
            let first = text.char_to_line(start.min(len));
            let from = text.line_to_char(first);
            let last = text.char_to_line(end.min(len).max(from));
            let to = content_range(text, last).1.max(from);
            self.set(slot, from, to);
            spans.push((self.indices[slot], from, to));
        }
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
    /// The excerpts of each linked document, a run per listing, and of each
    /// file, in order.
    by_doc: HashMap<DocId, Vec<Links>>,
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
    pub replacing: Option<(TabId, crate::state::progress::Reporter)>,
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

    /// The head says something else now: the edit that writes it in the tab.
    pub fn retitle(&mut self, head: String) -> Option<Edit> {
        if head == self.head {
            return None;
        }
        let delta = head.chars().count() as isize - self.head.chars().count() as isize;
        if let Some(first) = self.excerpts.first_mut() {
            first.gap = first.gap.wrapping_add_signed(delta);
            self.sums.add(0, delta);
        }
        let removed = std::mem::replace(&mut self.head, head.clone());
        Some(Edit { start: 0, removed, inserted: head })
    }

    pub fn widest(&self) -> usize {
        self.widest
    }

    /// Where block `index` starts and ends in the tab.
    pub fn block(&self, index: usize) -> (usize, usize) {
        let x = &self.excerpts[index];
        let start = self.sums.prefix(index) + x.gap;
        (start, start + x.len)
    }

    /// The separator in front of `index`.
    fn gap_text(&self, index: usize) -> String {
        let x = &self.excerpts[index];
        match (index, x.heads) {
            (0, _) => format!("{}\n{}:\n", self.head, x.path.display()),
            (_, true) => format!("\n\n{}:\n", x.path.display()),
            (_, false) => format!("\n{GAP}\n"),
        }
    }

    /// One file's hits, as text to append to the tab: each run of
    /// consecutive lines is an excerpt.
    pub fn append(&mut self, hits: &FileHits) -> String {
        let mut out = String::new();
        let listing = self.excerpts.len();
        let mut runs: Vec<(usize, Vec<&str>)> = Vec::new();
        for line in &hits.lines {
            match runs.last_mut() {
                Some((first, lines)) if *first + lines.len() == line.line => lines.push(&line.text),
                _ => runs.push((line.line, vec![&line.text])),
            }
            self.widest = self.widest.max(line.line + 1);
        }
        for (run, (first, lines)) in runs.into_iter().enumerate() {
            let text = lines.join("\n");
            let index = self.excerpts.len();
            self.excerpts.push(Excerpt {
                path: hits.path.clone(),
                src: Src::Unlinked { line: first },
                gap: 0,
                len: text.chars().count(),
                heads: run == 0,
                listing,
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

    /// The document and range block `index` stands for, when it is linked.
    fn span_of(&self, index: usize) -> Option<(DocId, usize, usize)> {
        match self.excerpts.get(index)?.src {
            Src::Linked { doc, run, slot } => {
                let (start, end) = self.by_doc.get(&doc)?.get(run)?.span(slot);
                Some((doc, start, end))
            }
            Src::Unlinked { .. } => None,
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
            closed.sort();
            closed.dedup();
            return Err(Refused::Closed(closed));
        }
        Ok(out)
    }

    /// Where character `pos` of `doc` is in the tab, when a block shows it.
    pub fn to_tab(&self, doc: DocId, pos: usize) -> Option<usize> {
        self.by_doc.get(&doc)?.iter().find_map(|links| {
            let slot = links.past(pos).checked_sub(1)?;
            let (start, end) = links.span(slot);
            (pos <= end).then(|| self.block(links.indices[slot]).0 + pos - start)
        })
    }

    /// Carets in the files, as carets in the tab: those no block shows go.
    pub fn carets_to_tab(&self, carets: &[(DocId, Caret)]) -> Vec<Caret> {
        carets
            .iter()
            .filter_map(|(doc, caret)| {
                Some(Caret { cursor: self.to_tab(*doc, caret.cursor)?, anchor: self.to_tab(*doc, caret.anchor)?, ..*caret })
            })
            .collect()
    }

    /// Whether `from..to` lies inside one block.
    pub fn holds(&self, (from, to): (usize, usize)) -> bool {
        self.locate(from, to).is_some()
    }

    /// Where `at` characters into block `index` is in its document.
    pub fn source_of(&self, index: usize, at: usize) -> Option<usize> {
        self.span_of(index).map(|(_, start, _)| start + at)
    }

    /// The document and character a position in the tab stands for.
    pub fn to_source(&self, pos: usize) -> Option<(DocId, usize)> {
        let index = self.locate(pos, pos)?;
        let (doc, start, _) = self.span_of(index)?;
        Some((doc, start + pos - self.block(index).0))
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
            Src::Linked { .. } => {
                let (doc, start, _) = self.span_of(index)?;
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

    /// Whether every excerpt is linked: nothing for a caret to open. Counted
    /// by document, so it costs the files open, not the excerpts.
    pub fn all_linked(&self) -> bool {
        self.by_doc.values().flatten().map(|links| links.indices.len()).sum::<usize>() == self.excerpts.len()
    }

    /// Whether some file not open yet has not been asked for: what makes
    /// looking at where the carets are worth doing. Stops at the first.
    pub fn wants_opening(&self) -> bool {
        self.by_path.iter().any(|(path, indices)| {
            !self.requested.contains(path)
                && indices.iter().any(|&i| matches!(self.excerpts[i].src, Src::Unlinked { .. }))
        })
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
        // A file listed twice is not next to itself.
        out.sort();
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
        if indices.is_empty() {
            return Vec::new();
        }
        // What is linked to it already keeps where it is; each listing
        // linked now is a run of its own.
        let mut spans: Vec<(usize, usize, usize)> = Vec::with_capacity(indices.len());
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
            spans.push((index, from, to));
            out.extend(self.rewrite(index, from, to, text, tab));
        }
        let keyed: Vec<(usize, (usize, usize, usize))> =
            spans.into_iter().rev().map(|span| (self.excerpts[span.0].listing, span)).collect();
        let runs = self.by_doc.entry(doc).or_default();
        for listing in keyed.chunk_by(|x, y| x.0 == y.0) {
            let run = runs.len();
            for (slot, &(_, (index, _, _))) in listing.iter().enumerate() {
                self.excerpts[index].src = Src::Linked { doc, run, slot };
            }
            runs.push(Links::of(listing.iter().map(|x| x.1).collect()));
        }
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
    ///
    /// Logarithmic in the excerpts of each listing of `doc`, plus the ones the
    /// edit touches:
    /// typing at a caret in each of thousands of them is one pass, not a pass
    /// per caret.
    pub fn source_edit(&mut self, doc: DocId, edit: &Edit) -> Vec<Edit> {
        let Some(runs) = self.by_doc.get_mut(&doc) else {
            return Vec::new();
        };
        let a = edit.start;
        let removed = edit.removed.chars().count();
        let inserted = edit.inserted.chars().count();
        let delta = inserted as isize - removed as isize;
        let mut inside = Vec::new();
        for links in runs.iter_mut() {
            links.follow(a, a + removed, inserted, &mut inside);
        }
        let mut out = Vec::new();
        for (index, start) in inside {
            let at = self.block(index).0 + (a - start);
            self.excerpts[index].len = self.excerpts[index].len.wrapping_add_signed(delta);
            self.sums.add(index, delta);
            out.push(Edit { start: at, removed: edit.removed.clone(), inserted: edit.inserted.clone() });
        }
        out
    }

    /// Derive again the blocks of `doc` an edit crossed the ends of, from what
    /// the document now holds: whole lines, from the line its start is on to
    /// the end of the line its end is on.
    pub fn settle(&mut self, doc: DocId, text: &Rope, tab: &Rope) -> Vec<Edit> {
        let Some(runs) = self.by_doc.get_mut(&doc) else {
            return Vec::new();
        };
        let mut spans = Vec::new();
        for links in runs.iter_mut() {
            links.settle(text, &mut spans);
        }
        // Back to front in the tab, so each edit leaves the blocks before it
        // where they were.
        spans.sort_unstable_by_key(|span| std::cmp::Reverse(span.0));
        spans
            .into_iter()
            .filter_map(|(index, from, to)| self.rewrite(index, from, to, text, tab))
            .collect()
    }

    /// The document is going: its excerpts keep the text they show, as lines
    /// of a file nothing has open.
    pub fn unlink(&mut self, doc: DocId, text: &Rope) {
        for links in self.by_doc.remove(&doc).into_iter().flatten() {
            for (slot, &index) in links.indices.iter().enumerate() {
                let start = links.span(slot).0.min(text.len_chars());
                self.excerpts[index].src = Src::Unlinked { line: text.char_to_line(start) };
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
            if !self.excerpts[index].heads {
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
        (0..self.excerpts.len()).filter_map(|index| self.span_of(index)).collect()
    }

    /// Line runs of the tab with what colours each: `None` for the head, the
    /// headers and the gaps, a file's path — and its document, when it is open
    /// — for its blocks. Only the runs that touch `first..last`.
    pub fn runs(&self, tab: &Rope, first: usize, last: usize) -> Vec<Run<'_>> {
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
            let doc = self.span_of(index).map(|(doc, _, _)| doc);
            out.push((from, to, Some((self.excerpts[index].path.as_path(), doc))));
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
        Asked { query: "x".into(), how: Default::default(), without: false, reach: Default::default(), include: String::new(), roots: Vec::new() }
    }

    fn table(head: &str) -> Linked {
        Linked::new(asked(), Pattern::new("x", Default::default(), " ").unwrap(), head.into())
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

    /// A file listed twice — two folders searched that both hold it — is two
    /// runs of excerpts over one document, and an edit lands in both.
    #[test]
    fn a_file_listed_twice_follows_in_both() {
        let mut docs: slotmap::SlotMap<DocId, ()> = slotmap::SlotMap::with_key();
        let doc = docs.insert(());
        let mut linked = table("S\n");
        let mut tab = Rope::from_str("S\n");
        for _ in 0..2 {
            let more = linked.append(&hits("/p/a.rs", &[(0, "a"), (2, "c")]));
            tab.insert(tab.len_chars(), &more);
        }
        let mut text = Rope::from_str("a\nb\nc\n");
        let edits = linked.link(doc, Path::new("/p/a.rs"), &text, &tab);
        apply(&mut tab, &edits);
        let edit = Edit { start: 4, removed: String::new(), inserted: "C".into() };
        apply(&mut text, std::slice::from_ref(&edit));
        let mapped = linked.source_edit(doc, &edit);
        assert_eq!(mapped.len(), 2);
        apply(&mut tab, &mapped);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\na\n..\nCc\n\n/p/a.rs:\na\n..\nCc");
        let edit = Edit { start: 0, removed: String::new(), inserted: "A".into() };
        apply(&mut text, std::slice::from_ref(&edit));
        let mapped = linked.source_edit(doc, &edit);
        apply(&mut tab, &mapped);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\nAa\n..\nCc\n\n/p/a.rs:\nAa\n..\nCc");
        assert_eq!(linked.to_source(tab.len_chars()), Some((doc, text.len_chars() - 1)));
        // And back: a place in the file is a place in the tab.
        let cc = text.line_to_char(2);
        assert_eq!(linked.to_tab(doc, cc).map(|at| tab.char(at)), Some('C'));
        assert_eq!(linked.to_tab(doc, text.line_to_char(1)), None, "line 2 is in no block");
    }

    /// Two listings of one file linked when the file had changed in between
    /// need not agree: an excerpt of one can hold a line that falls between
    /// two of the other, and an edit there still lands in it.
    #[test]
    fn listings_that_disagree_each_follow() {
        let mut docs: slotmap::SlotMap<DocId, ()> = slotmap::SlotMap::with_key();
        let doc = docs.insert(());
        let mut linked = table("S\n");
        let mut tab = Rope::from_str("S\n");
        let more = linked.append(&hits("/p/a.rs", &[(0, "a"), (1, "b"), (2, "c")]));
        tab.insert(tab.len_chars(), &more);
        let mut text = Rope::from_str("a\nb\nc\n");
        let edits = linked.link(doc, Path::new("/p/a.rs"), &text, &tab);
        apply(&mut tab, &edits);
        let more = linked.append(&hits("/p/a.rs", &[(0, "a"), (2, "c")]));
        tab.insert(tab.len_chars(), &more);
        let edits = linked.link(doc, Path::new("/p/a.rs"), &text, &tab);
        apply(&mut tab, &edits);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\na\nb\nc\n\n/p/a.rs:\na\n..\nc");
        let edit = Edit { start: 3, removed: String::new(), inserted: "B".into() };
        apply(&mut text, std::slice::from_ref(&edit));
        let mapped = linked.source_edit(doc, &edit);
        apply(&mut tab, &mapped);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\na\nbB\nc\n\n/p/a.rs:\na\n..\nc");
        let edit = Edit { start: 5, removed: String::new(), inserted: "C".into() };
        apply(&mut text, std::slice::from_ref(&edit));
        let mapped = linked.source_edit(doc, &edit);
        apply(&mut tab, &mapped);
        assert_eq!(tab.to_string(), "S\n\n/p/a.rs:\na\nbB\nCc\n\n/p/a.rs:\na\n..\nCc");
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
