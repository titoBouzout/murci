//! The fold commands that are about more than the block a caret is in: every
//! block of a selection, and a block with all that is inside it.

use super::*;

/// The blocks starting on some lines, and the lines whose block only the
/// colourer can find the end of.
#[derive(Default)]
struct Blocks {
    found: Vec<fold::Block>,
    by_scope: Vec<usize>,
}

/// The blocks that start on `first..=last`: with what is inside them, or only
/// the outermost. Costs the lines it is asked about and their blocks.
fn blocks_on(doc: &Document, tab_width: usize, (first, last): (usize, usize), nested: bool) -> Blocks {
    let mut blocks = Blocks::default();
    let mut line = first;
    while line <= last {
        let is_told = doc.opens_by_scope(line);
        let end = fold::extent(&doc.text, tab_width, line).filter(|_| !is_told || fold::cut_short(&doc.text, tab_width, line) != Some(line));
        let told = doc.block_at(line);
        let block = match (end, told) {
            (Some(end), _) => Some(fold::Block { head: line, end, told: false }),
            (None, Some(end)) => Some(fold::Block { head: line, end, told: true }),
            (None, None) => None,
        };
        if block.is_none() && is_told {
            blocks.by_scope.push(line);
        }
        line = match &block {
            Some(block) if !nested => block.end + 1,
            _ => line + 1,
        };
        blocks.found.extend(block);
    }
    blocks
}

impl AppState {
    /// The lines each selection reaches over, of those that are of more than one.
    pub(super) fn selected_blocks(&self, tab: TabId) -> Vec<(usize, usize)> {
        let Some(view) = self.views.get(&tab) else { return Vec::new() };
        let Some(doc) = self.docs.get(view.doc) else { return Vec::new() };
        view.carets().iter().filter_map(|caret| self.lines_with_blocks(view, doc, caret)).collect()
    }

    /// The lines a caret has selected, where a block starts in any of them: a
    /// few lines of the body of one mean the block they are in.
    pub(super) fn lines_with_blocks(&self, view: &EditorView, doc: &Document, caret: &Caret) -> Option<(usize, usize)> {
        let (first, last) = lines_selected(doc, caret)?;
        let tab_width = self.tab_width(doc);
        let has_block = |line| fold::foldable(&doc.text, tab_width, line) || doc.heads_block(line);
        (view.folds.any_in(first, last) || (first..=last).any(has_block)).then_some((first, last))
    }

    /// Fold, unfold or toggle every block that starts in these lines.
    pub(super) fn fold_selected(&mut self, tab: TabId, selected: Vec<(usize, usize)>, how: tab::FoldOp, w: &Workers) {
        let Some(view) = self.views.get(&tab) else { return };
        let Some(doc) = self.docs.get(view.doc) else { return };
        let is_folded = selected.iter().any(|&(first, last)| view.folds.any_in(first, last));
        let is_opening = match how {
            tab::FoldOp::Fold => false,
            tab::FoldOp::Unfold => true,
            tab::FoldOp::Toggle | tab::FoldOp::ToggleInside => is_folded,
        };
        if is_opening {
            return self.refold(tab, |folds, text, version, _| folds.unfold_in(text, version, &selected, how == tab::FoldOp::ToggleInside));
        }
        let tab_width = self.tab_width(doc);
        let mut all = Blocks::default();
        for lines in selected {
            let blocks = blocks_on(doc, tab_width, lines, how == tab::FoldOp::ToggleInside);
            all.found.extend(blocks.found);
            all.by_scope.extend(blocks.by_scope);
        }
        self.fold_found(tab, all, w);
    }

    /// The block at `line` and every one inside it: folded, or all of it back
    /// on screen where it is folded already.
    pub(super) fn toggle_inside(&mut self, tab: TabId, line: usize, w: &Workers) {
        let Some(view) = self.views.get(&tab) else { return };
        let Some(doc) = self.docs.get(view.doc) else { return };
        if view.folds.fold_at(line).is_some() || view.folds.hides(line) {
            return self.refold(tab, |folds, text, version, _| folds.unfold_inside(text, version, line));
        }
        let tab_width = self.tab_width(doc);
        let head = match blocks_on(doc, tab_width, (line, line), false) {
            Blocks { found, by_scope } if found.is_empty() && by_scope.is_empty() => {
                let read = fold::enclosing(&doc.text, tab_width, line);
                let told = doc.block_around(line).map(|(head, _)| head);
                match read.max(told) {
                    Some(head) => head,
                    None => return,
                }
            }
            _ => line,
        };
        let outer = blocks_on(doc, tab_width, (head, head), false);
        let Some(end) = outer.found.first().map(|block| block.end) else {
            return self.fold_found(tab, outer, w);
        };
        let blocks = blocks_on(doc, tab_width, (head, end), true);
        self.fold_found(tab, blocks, w);
    }

    fn fold_found(&mut self, tab: TabId, blocks: Blocks, w: &Workers) {
        let Blocks { found, by_scope } = blocks;
        if !found.is_empty() {
            self.refold(tab, |folds, text, version, _| folds.fold_all(text, version, found));
        }
        self.fold_by_scope(tab, by_scope, w);
    }

    /// Ask the colourer where the blocks starting on these lines end.
    pub(super) fn fold_by_scope(&mut self, tab: TabId, lines: Vec<usize>, w: &Workers) {
        if lines.is_empty() {
            return;
        }
        let Some(doc) = self.views.get(&tab).map(|view| view.doc) else { return };
        if let Some(text) = self.highlight_request(doc) {
            w.highlight.fold(FoldRequest { view: tab, lines, text: Box::new(text) });
        }
    }
}

/// The lines a caret has selected some of, when there is more than one: the
/// line a selection only reaches the start of is not among them.
fn lines_selected(doc: &Document, caret: &Caret) -> Option<(usize, usize)> {
    let len = doc.len_chars();
    let (start, end) = caret.range();
    let first = doc.text.char_to_line(start.min(len));
    let last = doc.text.char_to_line(end.min(len));
    let last = match last > first && doc.text.line_to_char(last) == end.min(len) {
        true => last - 1,
        false => last,
    };
    (last > first).then_some((first, last))
}
