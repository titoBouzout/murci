//! Edits: making them, taking them back, and carrying every view along.

use crate::state::popup::ColorPick;
use super::*;

impl AppState {
    pub(super) fn undo_redo(&mut self, tab: TabId, undo: bool, w: &Workers) {
        let Some(doc_id) = self.views.get(&tab).map(|v| v.doc) else {
            return;
        };
        if self.docs.get(doc_id).is_some_and(|d| d.linked.is_some()) {
            self.undo_linked(tab, doc_id, undo, w);
            return;
        }
        // An empty stack in a tab that was just restored, or reopened after
        // being closed, may only *look* empty: the steps that got this file
        // into this shape are held for it elsewhere. The store answers for a
        // tab closed this session without touching the disk; if it has nothing
        // and the file has never been read, this is the keystroke that asks
        // for it. Once — the reply carries every document's, and the read
        // never happens again.
        if self.wants_history(doc_id) {
            let adopted = self.adopt_history(doc_id);
            // Only a press that goes *back* is worth waiting for the file
            // over. Forwards is a run this session undid, which is here
            // already — and a stack with nothing behind it, in a file nothing
            // is kept for, would otherwise park every redo of the last step
            // and wait for an answer that cannot help it.
            if !adopted && undo && !self.undo_read {
                self.undo_pending.retain(|(at, _)| *at != tab);
                self.undo_pending.push((tab, undo));
                if !self.undo_asked {
                    self.undo_asked = true;
                    w.fs.undo_history();
                }
                return;
            }
        }
        let carets = {
            let Some(doc) = self.docs.get_mut(doc_id) else {
                return;
            };
            if undo {
                doc.undo()
            } else {
                doc.redo()
            }
        };
        let Some((carets, edits)) = carets else { return };
        let len = self.docs.get(doc_id).map(|d| d.len_chars()).unwrap_or(0);
        // The carets in a transaction are one view's, and `Carets` is what
        // says whether they are this one's to have back — see it for the three
        // answers and why each is what it is.
        let mine = match undo {
            true => carets.before_for(tab),
            false => carets.after_for(tab),
        };
        if let Some(view) = self.views.get_mut(&tab) {
            match mine {
                // Undo puts the carets back where they were, all of them: a
                // multi-caret edit is undone as the one action it was.
                Some(carets) => view.set_carets(carets.iter().map(|c| c.clamped(len)).collect()),
                // Otherwise this view follows the text, exactly the way
                // `follow_edits` moves every other view of the document.
                None => {
                    let map = document::Moved::by(&edits);
                    let moved = view
                        .carets()
                        .iter()
                        .map(|c| Caret {
                            cursor: map.map(c.cursor).min(len),
                            anchor: map.map(c.anchor).min(len),
                            goal_col: None,
                            primary: c.primary,
                        })
                        .collect();
                    view.set_carets(moved);
                }
            }
        }
        self.follow_edits(Some(tab), doc_id, &edits);
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
    }

    /// Record an edit that has already been applied, and claim whatever
    /// history was kept for this file first.
    ///
    /// The one door, so that "a step is recorded" is one thing and not four.
    /// The claiming is why it has to be: a history kept for a file — from
    /// `undo.bin`, or from a tab of it closed earlier — describes the text as
    /// the buffer was opened with, and the *first* edit is the last moment
    /// that is still what the buffer holds. Claimed by the keystroke that
    /// asked for it and nothing else, a restored tab lost its past to the user
    /// typing one character before pressing Ctrl+Z: the guard would refuse it
    /// from then on, correctly, for a text it no longer described.
    ///
    /// Recorded *underneath* what is about to go on top, which is exactly
    /// where it belongs — the steps that got the file into the shape it was
    /// opened in come before the ones that changed it since.
    ///
    /// Once per document per session: after the first step the history is not
    /// empty, and `wants_history` is a field read that says so. Nothing is
    /// asked of the disk here — a read would answer a frame later, against
    /// text that has moved on — so this claims what is already in hand and the
    /// first Ctrl+Z is still what opens the file.
    pub(super) fn record(&mut self, doc: DocId, tx: crate::state::history::Transaction, group: history::Grouping) {
        if self.wants_history(doc) {
            // The edits are applied by the time a transaction is recorded — a
            // multi-caret edit has to apply each splice before the next
            // caret's offsets can be read — so the buffer is already one
            // keystroke past what the kept history describes. The transaction
            // says by how much, exactly, which is what the guard is asked
            // about. Whether the buffer was ahead of its file needs no
            // arithmetic: a state is what says so, and this transaction has
            // not been given one yet.
            let chars = self
                .docs
                .get(doc)
                .map(|d| (d.len_chars() as isize - tx.chars_added()).max(0) as usize);
            if let Some(chars) = chars {
                self.claim_history(doc, chars);
            }
        }
        if let Some(document) = self.docs.get_mut(doc) {
            document.history.record_as(tx, group);
        }
    }

    /// Whether this document might have a history worth asking for.
    ///
    /// Nothing behind the caret, which is exact: a transaction is pushed by
    /// every edit and never dropped except by undo, which pushes it to the
    /// other stack. So a buffer with an empty undo stack holds the text it was
    /// opened with — which is what a kept history describes — whether that is
    /// because nothing has happened in it or because everything that did has
    /// been taken back. The second is not a corner: typing something and
    /// undoing it is the commonest way of arriving at the keystroke that goes
    /// looking for last night, and requiring *both* stacks empty meant a tab
    /// that had been typed in once never asked for the file at all.
    ///
    /// The exception is a buffer that was *emptied* rather than never filled:
    /// a reload or a revert throws the history away on purpose, and handing
    /// that buffer one from last time would put back something the editor had
    /// just decided no longer applies. `replaced` is the difference — and
    /// `History::can_adopt` carries the other half, that nothing has been let
    /// go of from the bottom of the stack since.
    pub(super) fn wants_history(&self, doc: DocId) -> bool {
        self.docs
            .get(doc)
            .is_some_and(|d| d.path.is_some() && !d.replaced && d.history.can_adopt())
    }

    /// Give a document the history that was kept for it, if it is still that
    /// document's history.
    ///
    /// Two map lookups and a move, and it says whether it found one — a
    /// keystroke that came up empty here is the one that asks the disk.
    ///
    /// The whole guard is the stamp, and the buffer answers all of it: the
    /// mark of the text it and its file last agreed on is a `u64` it already
    /// carries. Claimed by taking, so no second buffer can be handed the same
    /// absolute offsets — including one that does not fit, which is a history
    /// of a file this is not and is worth no further questions.
    pub(super) fn adopt_history(&mut self, doc: DocId) -> bool {
        let chars = self.docs.get(doc).map(Document::len_chars);
        match chars {
            Some(chars) => self.claim_history(doc, chars),
            None => false,
        }
    }

    /// The same, for a buffer whose text has already moved on by a known
    /// amount: the guard is about the text the history describes, and that is
    /// how long it was.
    pub(super) fn claim_history(&mut self, doc: DocId, chars: usize) -> bool {
        let Some(document) = self.docs.get(doc) else { return false };
        let Some(path) = document.path.clone() else { return false };
        let Some(entry) = self.undo_store.take(&path) else { return false };
        let Some(document) = self.docs.get_mut(doc) else { return false };
        if !entry.stamp.fits(chars, document.edited(), document.disk) {
            return false;
        }
        document.adopt(entry.undo, entry.redo);
        true
    }

    /// What to write on the way out, or `None` when the file on disk is
    /// already right.
    ///
    /// The store — which holds every tab closed this session — with the
    /// documents still open written over the top of it. What goes in for each
    /// of those is its live stack, or, for a tab nobody edited or undid in,
    /// whatever was kept for it last time, passed through untouched so that
    /// two quiet restarts in a row do not quietly lose it.
    ///
    /// Bounded by the open tabs plus a store that is bounded as it is filled,
    /// and it touches the disk for nothing: the stamp is three fields each
    /// document already carries.
    pub fn undo_histories(&self) -> Option<crate::user::undo::Store> {
        use crate::user::undo::{self, Entry, Stamp, Store};
        let edited = self
            .docs
            .values()
            .any(|doc| !doc.history.is_empty());
        // Nobody edited anything, nothing was closed with a history in it and
        // nobody asked for the file: whatever is in it is what we would write,
        // so it is not opened at all.
        if !edited && self.undo_store.is_empty() && !self.undo_read {
            return None;
        }
        // Every tab closed on the way here, and the histories from last time
        // that nothing has claimed. Both are already trimmed to what one
        // document may write.
        let mut out = self.undo_store.clone();
        // And what is in the file, when nothing this session has opened it: it
        // holds the tabs that came back and were never touched, and losing
        // them because nobody pressed Ctrl+Z would be this file forgetting
        // across two quiet restarts in a row.
        //
        // *Under* what is in hand, which is the whole reason it is `absorb`
        // and not a loop of inserts: a tab closed an hour ago is newer than
        // the file by a session, and writing the file's answer over it would
        // hand the next run a history the user has already moved past.
        if !self.undo_read {
            out.absorb(Store::load());
        }
        for doc in self.docs.values() {
            // Composed text a server sent is not a file and cannot be undone
            // back into one.
            if doc.read_only {
                continue;
            }
            let Some(path) = doc.path.clone() else { continue };
            if doc.history.is_empty() {
                // Untouched this session, so whatever is held for it still
                // describes it — including the stamp, which is why it is
                // carried whole rather than re-stamped.
                //
                // Unless the text was replaced under it: a buffer that was
                // reloaded or reverted is not what any kept entry describes,
                // and writing one out again would leave the next run to work
                // that out from a stamp. It is known here, so it goes here.
                if doc.replaced {
                    out.take(&path);
                }
                continue;
            }
            // Something happened in it, but there is still nothing *behind*
            // the caret: it was typed in and taken back, so the buffer holds
            // the text it was opened with — which is the text whatever is kept
            // for it describes. That past is still this file's past, and this
            // run only added a future to it. Written the way pressing Ctrl+Z
            // once more would have made it, so that leaving without doing so
            // costs nothing.
            //
            // The one buffer this is not true of is one whose text was
            // replaced under it, which is not what any kept entry describes,
            // however empty the stack behind it looks.
            if !doc.replaced && doc.history.can_adopt()
                && let Some(mut kept) = out.take(&path) {
                    kept.redo = undo::tail(doc.history.ahead(), undo::MAX_DOC_BYTES).to_vec();
                    out.insert(path, kept);
                    continue;
                }
            // Trimmed as it is copied, not after: a day of editing leaves a
            // stack far bigger than what will be written, and cloning the
            // whole of it to encode the last half-megabyte would be a copy the
            // size of the session, on the way out, for nothing.
            out.insert(
                path.clone(),
                Entry {
                    stamp: Stamp::of(doc.len_chars(), doc.edited(), doc.disk),
                    undo: undo::tail(doc.history.steps(), undo::MAX_DOC_BYTES).to_vec(),
                    redo: undo::tail(doc.history.ahead(), undo::MAX_DOC_BYTES).to_vec(),
                },
            );
        }
        Some(out)
    }

    /// Run one operation at every caret, as one undoable transaction.
    /// Put one of the checker's suggestions in place of the text it is about.
    ///
    /// One place, deliberately — the one exception in an editor where
    /// everything else is per caret. A suggestion is the replacement for
    /// *this* run of text ("the" for "teh", one space for two); another caret
    /// somewhere else has its own text and its own suggestions, and applying
    /// this one there would be putting one word's answer into another word's
    /// mouth. The carets that were there come back with undo, like any edit.
    pub(super) fn apply_correction(&mut self, view: TabId, at: usize, index: usize, w: &Workers) {
        let Some((doc_id, correction)) = self.correction_for(view, at) else {
            return;
        };
        let Some(replacement) = correction.replacements.get(index).cloned() else {
            return;
        };
        let Some(document) = self.docs.get(doc_id) else {
            return;
        };
        let (start, end) = document.correction_range(correction);
        // What identifies it once the borrow is over: where it starts, which
        // no two corrections share.
        let answered = (correction.line, correction.start_u16);
        // What the run being replaced was worth in the coordinates the marks
        // are written in, and what is going in its place, so the marks after it
        // can be moved by the difference.
        let was_u16 = correction.end_u16.saturating_sub(correction.start_u16);
        let now_u16 = replacement.encode_utf16().count();
        let after_u16 = correction.end_u16;
        let same_line = correction.end_line == correction.line;
        if let Some(view) = self.views.get_mut(&view) {
            view.set_carets(vec![Caret {
                anchor: start,
                cursor: end,
                goal_col: None,
                primary: true,
            }]);
        }
        self.edit(view, EditOp::Insert(replacement), w);
        // The complaint is answered: the squiggle goes now rather than when
        // the next check comes back, which is a second away over a network.
        //
        // And the marks *after* it on that line move by what the replacement
        // was worth. They are written as line and UTF-16 column, so a word one
        // letter shorter than the one it replaced leaves every squiggle to its
        // right one letter wide of the word it is about — for the second or so
        // until the next answer arrives, which is exactly long enough to see
        // them slide back. Only that one line: a suggestion is a word, and a
        // word has no newline in it, so nothing below has moved.
        if let Some(document) = self.docs.get_mut(doc_id)
            && let Some(items) = document.corrections.get_mut() {
                items.retain(|c| (c.line, c.start_u16) != answered);
                if same_line && now_u16 != was_u16 {
                    let (line, shift) = (answered.0, now_u16 as isize - was_u16 as isize);
                    let moved = |column: usize| (column as isize + shift).max(0) as usize;
                    for item in items.iter_mut().filter(|c| c.line == line) {
                        if item.start_u16 < after_u16 {
                            continue;
                        }
                        item.start_u16 = moved(item.start_u16);
                        if item.end_line == line {
                            item.end_u16 = moved(item.end_u16);
                        }
                    }
                }
            }
    }

    /// What a comment toggle would say it is about to do to this view — the
    /// caption that row carries instead of the one the menu file gave.
    ///
    /// It is the same [`comment_shape`] the edit itself is decided from, so the
    /// row cannot read "Uncomment" and then comment. `None` is the honest
    /// answer whenever nobody has looked or the carets disagree, and the file's
    /// own caption stands: "Toggle Comment" is true whatever the lines are.
    pub fn comment_caption(&self, view: TabId, block_row: bool) -> Option<String> {
        let view = self.views.get(&view)?;
        let doc = self.docs.get(view.doc)?;
        // Which of the two operations this row is, asked before the next line
        // blurs them: only the block command reaches out to the comment a
        // caret is standing inside, and the caption has to ask about exactly
        // the lines its own row will act on.
        let op = match block_row {
            true => EditOp::ToggleBlockComment,
            false => EditOp::ToggleComment,
        };
        // A language with no line comment — CSS, every XML dialect — has the
        // line row wrap instead, so it says what the block row says.
        let mut wraps = view.comments_at_carets(doc).map(|comments| (block_row || comments.prefix().is_none(), comments.pair().is_none()));
        let (block_row, has_no_pair) = wraps.next()?;
        if block_row && has_no_pair || wraps.any(|(wraps, _)| wraps != block_row) {
            return None;
        }

        // A caption is one word for an operation over every caret, and it is
        // read at the speed a menu opens — so it is bounded on both counts,
        // where the edit is not. Past either bound nobody has looked, and a row
        // that has not looked says the name it was given.
        const CARETS: usize = 64;
        const LINES: usize = 2_000;
        if view.carets().len() > CARETS {
            return None;
        }
        // The blocks of lines the toggle will act on, not the carets: two
        // carets in one block are one block there too, a block ending in a fold
        // reaches through it, and a caret inside a comment that spans lines
        // reaches out to the whole of it. Asked the same way here or the
        // caption answers about lines the edit is not about — a folded body
        // that is still plain under a head line that is commented.
        let carets = line_blocks(
            doc,
            &view.folds,
            view.carets(),
            &op,
            false,
            self.settings().match_scan_limit,
        );
        let len = doc.text.len_chars();
        let mut budget = LINES;
        let mut shape: Option<CommentShape> = None;
        for (caret, _) in &carets {
            let (start, end) = caret.range();
            let first = doc.text.char_to_line(start.min(len));
            let last = last_line_of(&doc.text, start.min(len), end.min(len));
            if last - first >= budget {
                return None;
            }
            let found = comment_shape(doc, first, last, &comments_of(doc, first, last), budget)?;
            budget -= last - first + 1;
            if found == CommentShape::Nothing {
                continue;
            }
            match shape {
                None => shape = Some(found),
                Some(had) if had == found => {}
                // Carets sitting in different states: the toggle answers each
                // of them on its own, and one caption cannot say two things.
                Some(_) => return None,
            }
        }

        Some(
            match (block_row, shape?) {
                (false, CommentShape::Plain) => "Comment Lines",
                (false, CommentShape::Lines) => "Uncomment Lines",
                (false, CommentShape::Block | CommentShape::Wrapped) => "Convert To Line Comment",
                (true, CommentShape::Plain) => "Comment Block",
                (true, CommentShape::Block | CommentShape::Wrapped) => "Uncomment Block",
                (true, CommentShape::Lines) => "Convert To Block Comment",
                (_, CommentShape::Nothing) => return None,
            }
            .to_string(),
        )
    }

    /// The parts of the text being pasted into this view, when it was copied
    /// here and they say more than it does: whole lines, or one for each caret.
    fn copied_for(&self, tab: TabId, text: &str) -> Option<Copied> {
        let copied = self.copied.as_ref()?;
        let view = self.views.get(&tab)?;
        let says_more = match copied.lines {
            // Above a line of results is not in the file the line is from.
            true => self.docs.get(view.doc)?.linked.is_none(),
            false => copied.parts.len() == view.carets().len(),
        };
        (says_more && same_text(&copied.text(), text)).then(|| copied.clone())
    }

    pub(super) fn edit(&mut self, tab: TabId, op: EditOp, w: &Workers) {
        if self.commit_completion(tab, &op, w) {
            return;
        }
        // The paste Paste And Indent asked for, arriving as an ordinary one:
        // the note is read here because this is where every edit passes,
        // whichever road it came by — egui's text or the fs worker's file
        // paths — and taking it is what stops it outliving the command.
        //
        // Ctrl+V leaves no note and follows `paste_indents`; the two commands
        // that say which they want leave one and are obeyed whatever the
        // preference is. Either way it is taken here, whatever the edit turns
        // out to be, so it cannot outlive the command that left it and lay out
        // a paste somebody makes later.
        let asked = match self.paste_indent.take() {
            Some((view, indent)) if view == tab => Some(indent),
            _ => None,
        };
        let op = match &op {
            EditOp::Paste(text) => {
                let indented = asked.unwrap_or(self.settings().paste_indents);
                match self.copied_for(tab, text) {
                    Some(copied) => EditOp::PasteCopied { copied, indented },
                    None if indented => EditOp::PasteIndented(text.clone()),
                    None => op,
                }
            }
            _ => op,
        };
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let doc_id = view.doc;
        let mut before: Vec<Caret> = view.carets().to_vec();
        // In a tab of results only the lines of files take an edit: a caret on
        // a file's name is left out of it rather than refusing the others.
        // And a line break typed there is the file's own: the tab's line
        // ending, for this edit, is the one the files under the carets use.
        let mut mixed = false;
        if let Some(linked) = self.docs.get(doc_id).and_then(|d| d.linked.as_deref()) {
            let kept: Vec<Caret> = before.iter().filter(|c| linked.holds(c.range())).copied().collect();
            if kept.is_empty() {
                self.set_status("only the lines of files can be edited here");
                return;
            }
            let mut endings: Vec<document::LineEnding> = kept
                .iter()
                .filter_map(|c| linked.to_source(c.cursor))
                .filter_map(|(doc, _)| self.docs.get(doc).map(|d| d.line_ending))
                .collect();
            endings.sort_by_key(|e| e.as_str());
            endings.dedup();
            mixed = endings.len() > 1;
            let ending = endings.first().copied().unwrap_or_default();
            if kept.len() < before.len() {
                self.set_status("carets outside the lines of files were left out");
                if let Some(view) = self.views.get_mut(&tab) {
                    view.set_carets(kept);
                    before = view.carets().to_vec();
                }
            }
            if let Some(doc) = self.docs.get_mut(doc_id) {
                doc.line_ending = ending;
            }
        }
        // The clipboard comes with `\n` whatever it was copied from, and a line
        // pasted into a file ends the way that file's lines do.
        let ending = self.docs.get(doc_id).map(|doc| doc.line_ending).unwrap_or_default();
        let op = match op {
            EditOp::Paste(text) => EditOp::Paste(ended(text, ending)),
            EditOp::PasteIndented(text) => EditOp::PasteIndented(ended(text, ending)),
            EditOp::PasteCopied { copied, indented } => {
                let parts = copied.parts.into_iter().map(|part| ended(document::plain(part), ending)).collect();
                EditOp::PasteCopied { copied: Copied { parts, ..copied }, indented }
            }
            EditOp::Fill(parts) => EditOp::Fill(parts.into_iter().map(|part| ended(part, ending)).collect()),
            op => op,
        };
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        // What this view is hiding, so a whole-line operation acts on the
        // *rows* the user is looking at: a folded block is one row, and taking
        // its head line alone would move a signature away from its body.
        let folds = view.folds.clone();
        let tab_width = self
            .docs
            .get(doc_id)
            .map_or_else(|| self.settings().tab_width, |doc| self.tab_width(doc));
        let tags = TagEdits {
            close: self.settings().auto_close_tags,
            scan: self.settings().match_scan_limit,
        };
        let separators = self.settings().word_separators.clone();
        let separators = separators.as_str();
        // What a keystroke here may do by itself, asked once: the switches and
        // the languages they have been turned off in, resolved against the
        // syntax the colourer reported for this document. A document with no
        // colours yet has no name to look up and gets the switches alone.
        let Some(auto) = self.docs.get(doc_id).map(|doc| self.auto_edits(doc)) else { return };
        let rules = edit_rules(self.docs.get(doc_id).and_then(|doc| doc.syntax_rules.clone()), auto);
        let indent_tabs = self.docs.get(doc_id).is_some_and(|doc| self.indent_tabs(doc));
        let prefs = EditPrefs { tab_width, indent_tabs, separators, tags, auto, rules };
        // The other name of each tag being renamed is edited by a caret of its
        // own, there for this one edit: one splice more, and one undo for both.
        let names = self.tags_renamed(tab, &op);
        let echoes = echoes(&before, &names);
        let mut acting: Vec<(Caret, bool)> = before.iter().map(|caret| (*caret, true)).collect();
        acting.extend(echoes.into_iter().map(|caret| (caret, false)));
        acting.sort_by_key(|(caret, _)| caret.range());
        let carets: Vec<Caret> = acting.iter().map(|(caret, _)| *caret).collect();
        let Some(doc) = self.docs.get_mut(doc_id) else {
            return;
        };
        // Composed text has nothing behind it to write back to; typing into it
        // would only lose what a server said.
        if doc.read_only {
            self.set_status("read-only");
            return;
        }
        let Some((edits, after)) =
            apply_at_carets(doc, &folds, &carets, &op, &prefs)
        else {
            return;
        };
        let after: Vec<Caret> = match names.is_empty() {
            true => after,
            // An edit of names is one caret out for each one in.
            false => after.into_iter().zip(&acting).filter(|(_, (_, own))| *own).map(|(caret, _)| caret).collect(),
        };
        let renaming = (!names.is_empty()).then(|| {
            let moved = document::Moved::by(&edits);
            let name = |start: usize| (moved.map(start), tag_name_end(&doc.text, moved.map(start)));
            (doc.version, names.iter().map(|(here, there)| (name(here.0), name(there.0))).collect())
        });
        if self.docs[doc_id].linked.is_some() && !edits.is_empty() {
            // Files that end their lines differently cannot share one line
            // break; nothing is passed on.
            if mixed && edits.iter().any(|e| e.inserted.contains(['\n', '\r'])) {
                if let Some(doc) = self.docs.get_mut(doc_id) {
                    for edit in edits.iter().rev() {
                        doc.apply_edit(&edit.inverse());
                    }
                }
                self.set_status("these files end their lines differently: break the lines in each on its own");
                return;
            }
            self.edit_linked(tab, doc_id, edits, (before, after), grouping(&op), w);
            return;
        }
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.clone());
            view.renaming = renaming;
        }
        // Carets moved and the text did not — a line slid past an identical
        // one. Nothing to record, nothing to recolour, and nothing for the
        // other views of this document to follow: an undo step here would be
        // one that undoes nothing. A bracket stepped over still ends its call.
        if edits.is_empty() {
            self.refresh_signature(tab, &op, w);
            return;
        }
        let len = self.docs.get(doc_id).map_or(0, Document::len_chars);
        let is_partial = before.iter().any(Caret::has_selection) && !after.iter().any(|caret| caret.range() == (0, len));
        // Converting a file's indentation *is* saying what that file indents
        // with: the next Tab typed into it has to agree with every line above
        // the caret.
        if let EditOp::ConvertIndent { tabs } = op
            && !is_partial
            && let Some(doc) = self.docs.get_mut(doc_id) {
                doc.indent.tabs = Some(tabs);
                // Over whatever else was said of it.
                if doc.chosen.indent.or(doc.config.indent).tabs.is_some() {
                    doc.chosen.indent.tabs = Some(tabs);
                }
            }
        self.follow_edits(Some(tab), doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            grouping(&op),
        );

        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
        // And what the text now is may be a longer name being typed towards a
        // list that is already up, or the `.` that opens one. Last, because it
        // asks about the text as it stands after the edit.
        self.refresh_completions(tab, &op, w);
        // And it may be the bracket that opened a call, or the comma that
        // moved along it.
        self.refresh_signature(tab, &op, w);
        if !self.lay_out_typed(tab, &op, w) {
            self.indent_closed(tab, &op, w);
        }
        self.replace_typed(tab, &op, w);
    }

    /// Move or copy a selection to where it was dragged. The one the pointer
    /// holds, there being one pointer; the others stay, shifted.
    pub(super) fn drop_selection(&mut self, tab: TabId, (held, to): (usize, usize), copy: bool, w: &Workers) {
        let Some(view) = self.views.get(&tab) else { return };
        let Some(doc) = self.docs.get(view.doc) else { return };
        if doc.read_only {
            self.set_status("read-only");
            return;
        }
        if doc.linked.is_some() {
            self.set_status("each of these is part of a file: move it in its tab");
            return;
        }
        let is_held = |caret: &Caret| caret.has_selection() && (caret.range().0..caret.range().1).contains(&held);
        let Some(index) = view.carets().iter().position(is_held) else { return };
        let (start, end) = view.carets()[index].range();
        let to = to.min(doc.len_chars());
        if !copy && (start..=end).contains(&to) {
            return;
        }
        let text = doc.text.slice(start..end).to_string();
        let put = Edit { start: to, removed: String::new(), inserted: text.clone() };
        let taken = Edit { start, removed: text, inserted: String::new() };
        let len = end - start;
        // The later of the two first, so that each is where it says.
        let (edits, at) = match (copy, to >= end) {
            (true, _) => (vec![put], to),
            (false, true) => (vec![put, taken], to - len),
            (false, false) => (vec![taken, put], to),
        };
        let place = |carets: &mut Vec<Caret>| {
            for caret in carets.iter_mut() {
                caret.primary = false;
                caret.goal_col = None;
            }
            carets[index] = Caret { anchor: at, cursor: at + len, goal_col: None, primary: true };
        };
        let doc_id = view.doc;
        self.splice_with(tab, doc_id, edits, history::Grouping::Alone, place, w);
    }

    /// Put what the system replaces a word by in its place, once the word has
    /// ended, in prose: text that is no code, a comment or a string. An undo step
    /// of its own, which gives the word back.
    fn replace_typed(&mut self, tab: TabId, op: &EditOp, w: &Workers) {
        if self.text_replacements.is_empty() || !self.settings.text_replacements {
            return;
        }
        let ended = match op {
            EditOp::Insert(typed) => single_char(typed).filter(|c| c.is_whitespace() || c.is_ascii_punctuation()),
            EditOp::Newline => Some('\n'),
            _ => None,
        };
        let Some(ended) = ended else { return };
        let Some(view) = self.views.get(&tab) else { return };
        let Some(doc) = self.docs.get(view.doc).filter(|doc| !doc.read_only && doc.linked.is_none()) else { return };
        let is_prose = doc.commit.is_some() || matches!(doc.language, Language::PlainText | Language::Markdown);
        let mut edits: Vec<Edit> = Vec::new();
        for caret in view.carets().iter().rev().filter(|caret| !caret.has_selection()) {
            // Return may have indented the line it began.
            let mut end = caret.cursor;
            while end > 0 && ended == '\n' && matches!(doc.text.char(end - 1), ' ' | '\t') {
                end -= 1;
            }
            let Some(end) = end.checked_sub(1).filter(|at| doc.text.char(*at) == ended) else { continue };
            let end = if ended == '\n' && end > 0 && doc.text.char(end - 1) == '\r' { end - 1 } else { end };
            // The longest that ends there and is no part of a longer word.
            let found = self
                .text_replacements
                .iter()
                .filter_map(|(word, by)| {
                    let start = end.checked_sub(word.chars().count()).filter(|start| *start < end && doc.text.slice(*start..end) == word.as_str())?;
                    let is_whole = start == 0 || doc.text.char(start - 1).is_whitespace() || !word.starts_with(char::is_alphanumeric) || doc.text.char(start - 1).is_ascii_punctuation();
                    is_whole.then_some((start, word, by))
                })
                .min_by_key(|(start, ..)| *start);
            if let Some((start, word, by)) = found
                && (is_prose || doc.place_of(start) == Some(brackets::Place::Text))
            {
                edits.push(Edit { start, removed: word.clone(), inserted: by.clone() });
            }
        }
        let doc_id = view.doc;
        self.splice(tab, doc_id, edits, history::Grouping::Alone, w);
    }

    /// Move the lines a bracket has just been typed under to a step inside the
    /// block it closes, each keeping what it has beyond the first of them. An
    /// undo step of its own, so one press takes back only this.
    fn indent_closed(&mut self, tab: TabId, op: &EditOp, w: &Workers) {
        let EditOp::Insert(typed) = op else { return };
        let Some(close) = single_char(typed).filter(|close| opener_of(*close).is_some()) else { return };
        let Some(view) = self.views.get(&tab) else { return };
        let Some(doc) = self.docs.get(view.doc) else { return };
        let auto = self.auto_edits(doc);
        let Some(rules) = doc.syntax_rules.as_deref().filter(|_| auto.closed_block) else { return };
        let step = if self.indent_tabs(doc) { "\t".to_string() } else { " ".repeat(self.tab_width(doc)) };
        let mut edits: Vec<Edit> = Vec::new();
        // From the bottom, and a block inside one done already is left as it is.
        for caret in view.carets().iter().rev() {
            let Some(at) = caret.cursor.checked_sub(1).filter(|at| !caret.has_selection() && doc.text.get_char(*at) == Some(close)) else { continue };
            let line = doc.text.char_to_line(at);
            let is_first = doc.text.slice(doc.text.line_to_char(line)..at).chars().all(char::is_whitespace);
            let Some(open) = opener_line(doc, at, close).filter(|open| is_first && open + 1 < line) else { continue };
            if edits.last().is_none_or(|last| doc.text.line_to_char(line) <= last.start) {
                edits.extend(indented_inside(doc, rules, (open, line), &step));
            }
        }
        let doc_id = view.doc;
        self.splice(tab, doc_id, edits, history::Grouping::Alone, w);
    }

    /// The names of the tags an edit renames: the one each caret is in, and the
    /// one that answers it.
    ///
    /// None where the edit is more than a name being changed, where it reaches
    /// out of the name, or where a caret is at the other one already.
    fn tags_renamed(&self, tab: TabId, op: &EditOp) -> Vec<tab::TagNames> {
        let kept = |text: &str| !text.is_empty() && text.chars().all(in_tag_name);
        let (before, after) = match op {
            EditOp::Insert(text) if kept(text) => (false, false),
            EditOp::DeleteSelection => (false, false),
            EditOp::Backspace | EditOp::DeleteWord { forward: false, .. } => (true, false),
            EditOp::Delete | EditOp::DeleteWord { forward: true, .. } => (false, true),
            _ => return Vec::new(),
        };
        let settings = self.settings();
        let Some(view) = self.views.get(&tab).filter(|_| settings.rename_tags) else { return Vec::new() };
        let Some(doc) = self.docs.get(view.doc).filter(|doc| !doc.read_only && doc.linked.is_none()) else { return Vec::new() };
        let known = view.renaming.as_ref().filter(|(version, _)| *version == doc.version).map_or(&[][..], |(_, names)| names);
        let carets = view.carets();
        // Each with whether every caret in it stays in it.
        let mut names: Vec<(tab::TagNames, bool)> = Vec::new();
        for caret in carets {
            let (from, to) = caret.range();
            let holds = |(start, end): (usize, usize)| start <= from && to <= end;
            let either = known.iter().find_map(|&(here, there)| match (holds(here), holds(there)) {
                (true, _) => Some((here, there)),
                (_, true) => Some((there, here)),
                _ => None,
            });
            let pair = either.or_else(|| tag_pair(&doc.text, caret.cursor, settings.match_scan_limit, &|at| doc.place_of(at)));
            let Some((here, there)) = pair.filter(|(here, _)| holds(*here)) else { continue };
            // With nothing selected, what goes is beside the caret.
            let bare = from == to;
            let outside = bare && (before && from == here.0 || after && to == here.1);
            // Carets are sorted and disjoint, so the first to reach it decides.
            let reached = carets.get(carets.partition_point(|c| c.range().1 < there.0)).is_some_and(|c| c.range().0 <= there.1);
            match names.iter_mut().find(|((had, _), _)| *had == here) {
                Some((_, stays)) => *stays &= !outside,
                None => names.push(((here, there), !outside && !reached)),
            }
        }
        names.into_iter().filter(|(_, stays)| *stays).map(|(pair, _)| pair).collect()
    }

    /// Open the wheel on the colour at a character.
    ///
    /// Two ways of asking, exactly as the report has: the pointer opened it and
    /// the box is placed around the pointer, or a chord did and it hangs under
    /// the value. Nothing opens on a character with no colour on it, so the
    /// command is simply absent where it would have nothing to work on.
    pub(super) fn pick_color(&mut self, view: TabId, at: usize, pointer: Option<(f32, f32)>) {
        let Some(doc_id) = self.views.get(&view).map(|v| v.doc) else {
            return;
        };
        let Some(doc) = self.docs.get(doc_id) else {
            return;
        };
        // A composed document — a hover reply, a list of places — has nothing
        // behind it to write to. The swatch is still drawn there; the wheel is
        // a way of typing, and there is no typing in one. Nor is there in a
        // tab of results, whose text is only ever what its files say.
        if doc.read_only || doc.linked.is_some() {
            return;
        }
        let Some(swatch) = doc.color_at(at, true) else {
            return;
        };
        // A relative colour (`rgb(from …)`) reads as a colour and is not one
        // thing: it is a *relationship* to another one, and writing a flat
        // triple over it would delete the relationship silently. Said out
        // loud, because the swatch is right there and doing nothing would look
        // like a bug.
        if !swatch.pickable() {
            self.set_status("that color is written in terms of another one");
            return;
        }
        if let Some(window) = self.window_of_view(view) {
            self.window = window;
        }
        if let Some(doc) = self.docs.get_mut(doc_id) {
            doc.history.end_run();
        }
        self.win_mut().picker = Some(ColorPick {
            view,
            rgba: swatch.tint.rgba,
            pointer,
            target: PickTarget::Text {
                doc: doc_id,
                start: swatch.tint.start,
                end: swatch.tint.end,
                notation: swatch.notation,
            },
        });
    }

    /// Open the wheel on the colour the scheme draws the innermost scope at a
    /// character in — `text` where it says nothing, which is what is on screen.
    ///
    /// The innermost scope because it is the one thing the stack names exactly:
    /// widening the rule is a matter of editing the overrides file, which
    /// `customize_color_scheme` opens.
    pub(super) fn pick_scope_color(&mut self, doc: DocId, version: u64, view: TabId, at: usize, scopes: &[String]) {
        if self.docs.get(doc).is_none_or(|d| d.version != version) {
            return;
        }
        let Some(scope) = scopes.last() else {
            self.set_status("no scope here".to_string());
            return;
        };
        let stack: Vec<syntect::parsing::Scope> =
            scopes.iter().filter_map(|s| syntect::parsing::Scope::new(s).ok()).collect();
        let color = self.scheme.of_scopes(&stack).fg;
        if let Some(window) = self.window_of_view(view) {
            self.window = window;
        }
        self.win_mut().picker = Some(ColorPick {
            view,
            rgba: color.to_srgba_unmultiplied(),
            pointer: None,
            target: PickTarget::Scope {
                scope: std::sync::Arc::from(scope.as_str()),
                at,
            },
        });
        self.set_status(format!("color of {scope} in {}", self.scheme.name));
    }

    /// Put a change to the scheme in force on, on its way to its file. A change
    /// to a scheme as shipped is a change to the customized one, so the setting
    /// follows it there, as a step the settings window's Cancel takes back.
    pub(super) fn scheme_changed(&mut self, (scheme, errors): (ColorScheme, Vec<String>)) {
        if scheme.name != self.scheme.name {
            let shade = self.theme.shade;
            self.settings_mut().set_scheme(shade, scheme.name.clone());
            self.touch_setting(SettingsGroup::Settings, Settings::scheme_field(shade).to_string());
        }
        self.scheme = scheme;
        self.scheme_errors = errors;
        self.repaint_highlights();
        self.user_file_touched(crate::user::UserFile::ColorScheme);
    }

    /// Open the scheme's overrides, as Sublime's "Customize Color Scheme" does.
    /// A missing file is written first, so the tab has a path to save to.
    pub(super) fn customize_color_scheme(&mut self, w: &Workers) {
        let name = self.scheme.custom_name().to_string();
        // Editing the customization of a scheme as shipped is asking to see it.
        if name != self.scheme.name {
            let shade = self.theme.shade;
            self.settings_mut().set_scheme(shade, name.clone());
            self.show_scheme(&name);
        }
        let overrides = self.scheme.custom.clone();
        let tx = w.actions.clone();
        std::thread::spawn(move || { let mut task = crate::state::progress::Work::new("Writing the color scheme").passing().start(&tx);
            let Some(path) = crate::user::color_scheme::custom_path(&name) else {
                task.fail(format!("{name}: no overrides file"));
                return;
            };
            if !path.exists() {
                match overrides.save(&name) {
                    Ok((path, text)) => wrote_user_file(&tx, Some(path), &text),
                    Err(err) => {
                        task.fail(format!("{name}: {err}"));
                        return;
                    }
                }
            }
            let _ = tx.send(Action::OpenPath(path));
        });
    }

    /// A different random uuid at each caret, over its selection.
    pub(super) fn insert_uuid(&mut self, view: TabId, w: &Workers) {
        let Some(count) = self.views.get(&view).map(|v| v.carets().len()) else {
            return;
        };
        let uuids: Result<Vec<String>, getrandom::Error> = (0..count)
            .map(|_| {
                let mut bytes = [0u8; 16];
                getrandom::fill(&mut bytes)?;
                Ok(codec::uuid_v4(bytes))
            })
            .collect();
        match uuids {
            Ok(uuids) => self.edit(view, EditOp::Fill(uuids), w),
            Err(err) => self.set_status(format!("no randomness for a uuid: {err}")),
        }
    }

    /// The wheel moved: write the colour wherever it is pointing.
    pub(super) fn color_picked(&mut self, rgba: [u8; 4], w: &Workers) {
        let Some(pick) = self.win().picker.clone() else { return };
        match pick.target {
            PickTarget::Text { .. } => self.write_color(rgba, w),
            PickTarget::Scope { scope, .. } => {
                if pick.rgba == rgba {
                    return;
                }
                self.scheme_rev += 1;
                let changed = self.scheme.with_rule(&scope, rgba, self.scheme_rev);
                self.scheme_changed(changed);
                if let Some(picker) = self.win_mut().picker.as_mut() {
                    picker.rgba = rgba;
                }
            }
        }
    }

    /// Put the wheel away, and with it the run of rewrites it was making: the
    /// next turn of a wheel opened again is a step of its own, however soon
    /// after this one it comes.
    pub(super) fn close_picker(&mut self) {
        let Some(pick) = self.win_mut().picker.take() else { return };
        // The last colour may still be on its way back from the server.
        let owed = self.asks.values_mut().find(|ask| ask.kind == Ask::Spell && ask.view == pick.view);
        if let Some(Footing::Color { left, .. }) = owed.map(|ask| &mut ask.footing)
            && matches!(pick.target, PickTarget::Text { notation: None, .. })
        {
            *left = Some(pick);
            return;
        }
        self.end_pick(&pick);
    }

    /// What was picked at one sitting is one undo.
    fn end_pick(&mut self, pick: &ColorPick) {
        if let PickTarget::Text { doc, .. } = pick.target
            && let Some(document) = self.docs.get_mut(doc)
        {
            document.history.end_run();
        }
    }

    /// Write the colour the wheel is on into the document.
    ///
    /// One splice, at the range the picker is holding — which it then moves to
    /// what was written, because the two notations are not the same length and
    /// the next drag has to land on the value that is there now, not on the one
    /// that was. The highlight map is no help here: it is a frame behind by
    /// design, and this happens sixty times a second.
    pub(super) fn write_color(&mut self, rgba: [u8; 4], w: &Workers) {
        let Some(pick) = self.win().picker.clone() else { return };
        let PickTarget::Text { notation, .. } = pick.target else {
            return;
        };
        if pick.rgba == rgba {
            return;
        }
        match notation {
            Some(notation) => {
                let Some(text) = crate::syntax::color::format(rgba, notation) else { return };
                match self.put_color(&pick, text, rgba, w) {
                    Some(pick) => self.win_mut().picker = Some(pick),
                    None => self.close_picker(),
                }
            }
            None => {
                let pick = ColorPick { rgba, ..pick };
                self.win_mut().picker = Some(pick.clone());
                self.ask_spelling(&pick, false, w);
            }
        }
    }

    /// Ask how the colour the wheel is on is written where it stands. One
    /// question at a time: the wheel turns faster than a server answers, and
    /// the answer to this one asks again if it has turned since. `closed` is a
    /// wheel that is gone, which the question then keeps.
    fn ask_spelling(&mut self, pick: &ColorPick, closed: bool, w: &Workers) {
        let PickTarget::Text { doc, start, end, .. } = pick.target else { return };
        let is_it = |ask: &PendingAsk| ask.kind == Ask::Spell && ask.view == pick.view;
        if self.asks.values().any(is_it) {
            return;
        }
        let Some(doc) = self.docs.get(doc).filter(|doc| start < end && end <= doc.len_chars()) else {
            return self.close_picker();
        };
        let ((line, character), (end_line, end_character)) = (doc.lsp_position(start), doc.lsp_position(end));
        let span = crate::workers::lsp::Span { line, character, end_line, end_character };
        let detail = Detail::Color { rgba: pick.rgba, span };
        self.lsp_query(pick.view, Question { at: Some(start), auto: true, detail, ..Question::about(Ask::Spell) }, w);
        if closed
            && let Some(Footing::Color { left, .. }) = self.asks.values_mut().find(|ask| is_it(ask)).map(|ask| &mut ask.footing)
        {
            *left = Some(pick.clone());
        }
    }

    /// What the server said: of the ways it knows, the one the text was in.
    /// `left` is the wheel that asked, where it has been closed.
    pub(super) fn color_spelled(&mut self, view: TabId, asked: [u8; 4], left: Option<ColorPick>, ways: &[String], w: &Workers) {
        let Some(window) = self.window_of_view(view) else { return };
        let closed = left.is_some();
        let open = self.win_by(window).and_then(|win| win.picker.clone()).filter(|pick| pick.view == view);
        let Some(pick) = left.or(open) else { return };
        let PickTarget::Text { doc, start, end, notation: None } = pick.target else { return };
        let old = self.docs.get(doc).filter(|doc| end <= doc.len_chars()).map(|doc| doc.text.slice(start..end).to_string());
        // `Color(`, `#`: what comes before the numbers.
        let shape = |text: &str| text.find(['(', '#']).map_or(String::new(), |at| text[..=at].to_string());
        let old = old.map(|old| shape(&old)).unwrap_or_default();
        let Some(text) = ways.iter().find(|way| shape(way) == old).or(ways.first()) else { return };
        let was = std::mem::replace(&mut self.window, window);
        let put = self.put_color(&pick, text.clone(), pick.rgba, w);
        if !closed {
            self.win_mut().picker = put.clone();
        }
        match put {
            Some(pick) if pick.rgba != asked => self.ask_spelling(&pick, closed, w),
            Some(pick) if closed => self.end_pick(&pick),
            Some(_) => {}
            None => self.end_pick(&pick),
        }
        self.window = was;
    }

    /// Splice a colour in over the one a wheel is holding, and what it holds
    /// then. Nothing where that is not there any more.
    fn put_color(&mut self, pick: &ColorPick, text: String, rgba: [u8; 4], w: &Workers) -> Option<ColorPick> {
        let PickTarget::Text { doc: doc_id, start, end, notation } = pick.target else {
            return None;
        };
        let tab = pick.view;
        let doc = self.docs.get(doc_id)?;
        // The buffer moved out from under the picker — undone, reloaded,
        // edited in another view. Nothing is written over text nobody has
        // looked at.
        if start >= end || end > doc.len_chars() {
            return None;
        }
        let removed = doc.text.slice(start..end).to_string();
        if removed == text {
            return Some(ColorPick { rgba, ..pick.clone() });
        }
        let edit = Edit {
            start,
            removed,
            inserted: text.clone(),
        };
        let before: Vec<Caret> = match self.views.get(&tab) {
            Some(view) => view.carets().to_vec(),
            None => Vec::new(),
        };
        let doc = self.docs.get_mut(doc_id)?;
        doc.apply_edit(&edit);
        let edits = vec![edit];
        let moved = document::Moved::by(&edits);
        let after: Vec<Caret> = before
            .iter()
            .map(|caret| Caret {
                anchor: moved.map(caret.anchor),
                cursor: moved.map(caret.cursor),
                ..*caret
            })
            .collect();
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(after.clone());
        }
        self.follow_edits(Some(tab), doc_id, &edits);
        self.record(
            doc_id,
            Transaction::new(Carets::Of(tab, before, after), edits),
            history::Grouping::Picking,
        );
        self.request_highlight(doc_id, w);
        self.notify_lsp_change(doc_id, w);
        Some(ColorPick {
            rgba,
            target: PickTarget::Text { doc: doc_id, start, end: start + text.chars().count(), notation },
            ..pick.clone()
        })
    }

    /// Carry every *other* view of this document along with an edit.
    ///
    /// `edited` is the view that made it, whose carets are its own to place;
    /// `None` is nobody's edit — a server's answer applied to a file the user
    /// may not even be looking at — and then every view of it follows the text,
    /// including the one that asked.
    ///
    /// Two tabs can show one file, and the one that was not typed in still has
    /// carets pointing at absolute positions that just moved. They are mapped
    /// through the edits rather than left where they were — a caret that is
    /// silently a hundred characters off is exactly the "lazy became stale"
    /// failure. Bounded by carets times edits in the other views of this one
    /// document; nothing here walks the document.
    pub(super) fn follow_edits(&mut self, edited: Option<TabId>, doc: DocId, edits: &[Edit]) {
        self.follow_views(edited, doc, edits);
        // And every tab of results showing lines of it.
        self.mirror(doc, edits, None);
    }

    /// The views of one document, and what is kept as places in it, carried
    /// along with edits already applied to it.
    pub(super) fn follow_views(&mut self, edited: Option<TabId>, doc: DocId, edits: &[Edit]) {
        let len = self.docs.get(doc).map(|d| d.len_chars()).unwrap_or(0);
        // The prose report points at a character in this text, and the text
        // just moved: the word it is about has been typed over, or has slid
        // along. It is a glance, like it is under a scroll, and it goes — for
        // every view of this document, since the box may be pointing into
        // another window's tab on the same file.
        self.close_report_of_doc(doc);
        let tops = self.tops_elsewhere(edited, doc, edits);
        // The folds move with the text exactly as the carets do, and in every
        // view of it including the one that typed: a fold is the user saying
        // "hide these lines", which is authoritative, so it is stored as
        // offsets and shifted rather than worked out again. The rope clone is
        // an `Arc` bump — the loop below needs the text while `self.views` is
        // borrowed mutably.
        if let Some((text, version)) = self
            .docs
            .get(doc)
            .map(|d| (d.text.clone(), d.version))
            .filter(|_| self.views.values().any(|v| v.doc == doc && !v.folds.is_empty()))
        {
            for view in self.views.values_mut().filter(|v| v.doc == doc) {
                view.folds.edited(edits, &text, version);
            }
        }
        // The places the caret has been move with the text as well — a history
        // of offsets that no longer mean what they meant is the same "lazy
        // became stale" failure as a caret left behind. Bounded by the entries
        // in a capped list times the edits of one keystroke.
        let of_doc: HashSet<TabId> = self
            .views
            .iter()
            .filter(|(_, v)| v.doc == doc)
            .map(|(id, _)| *id)
            .collect();
        // Every window's trail, not just this one's: the other window may have
        // its own tab on this document, and its places go stale the moment
        // ours moves. Only the places in a document that is *open* are offsets
        // to move — a place in a file nobody is holding is a line in a file on
        // disk, which this edit is not about.
        let moved = document::Moved::by(edits);
        if let Some(text) = self.docs.get(doc).map(|d| d.text.clone()) {
            for view in self.views.values_mut().filter(|v| v.doc == doc) {
                view.move_decorations(&moved, &text);
            }
        }
        self.origins_follow(edited, doc, |pos| moved.map(pos).min(len));
        for win in self.windows.iter_mut() {
            // Moved by what was typed at the carets above.
            if let Some(list) = win.completion.as_mut().filter(|list| list.doc == doc) {
                list.runs.iter_mut().for_each(|run| run.start = moved.map(run.start));
                list.at = moved.map(list.at);
            }
            win.jumps.remap(|view, pos| of_doc.contains(&view).then(|| moved.map(pos).min(len)));
        }
        for (id, view) in self.views.iter_mut() {
            if Some(*id) == edited || view.doc != doc {
                continue;
            }
            let carets = view
                .carets()
                .iter()
                .map(|caret| {
                    Caret {
                        cursor: moved.map(caret.cursor).min(len),
                        anchor: moved.map(caret.anchor).min(len),
                        goal_col: None,
                        primary: caret.primary,
                    }
                })
                .collect();
            view.set_carets(carets);
            // Following an edit is not a reason to scroll a tab the user is
            // not looking at.
            view.follow_cursor = false;
            view.center_cursor = false;
        }
        // Nor is it one to show it other lines than it did.
        for (id, top, into) in tops {
            let top = match moved.map(top + 1).checked_sub(1) {
                Some(at) => at.min(len),
                None => 0,
            };
            let Some(line) = self.docs.get(doc).map(|d| d.text.char_to_line(top)) else { continue };
            if let Some(view) = self.views.get_mut(&id) {
                view.scroll_y = view.folds.to_visible(line) as f64 + into;
            }
        }
    }

    /// Where the page of every other view of a document began before edits
    /// already in it, when they change how many lines there are above.
    fn tops_elsewhere(&self, edited: Option<TabId>, doc: DocId, edits: &[Edit]) -> Vec<(TabId, usize, f64)> {
        let others = || self.views.iter().filter(|(id, view)| edited.is_some_and(|edited| edited != **id) && view.doc == doc && view.scroll_y > 0.0);
        let breaks = |text: &str| text.contains(['\n', '\r']);
        if others().next().is_none() || !edits.iter().any(|edit| breaks(&edit.removed) || breaks(&edit.inserted)) {
            return Vec::new();
        }
        let Some(mut was) = self.docs.get(doc).map(|d| d.text.clone()) else { return Vec::new() };
        for edit in edits.iter().rev().map(Edit::inverse) {
            was.remove(edit.start..edit.start + edit.removed.chars().count());
            was.insert(edit.start, &edit.inserted);
        }
        let top = |view: &EditorView| was.line_to_char(view.folds.to_doc(view.scroll_y as usize).min(was.len_lines() - 1));
        others().map(|(id, view)| (*id, top(view), view.scroll_y.fract())).collect()
    }

    pub(super) fn move_cursor(&mut self, tab: TabId, motion: Motion, extend: bool) {
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return;
        };
        // Where this view breaks lines, which is what Up and Down step by. Zero
        // columns means it has never been drawn, and then there is no wrapping
        // to speak of yet.
        let wrap = view
            .prefs
            .word_wrap(self.settings(), doc.syntax.as_deref())
            .then_some(view.cols)
            .filter(|cols| *cols > 0);
        let tab_width = self.tab_width(doc);

        let carets = view
            .carets()
            .iter()
            .map(|caret| {
                // Collapsing a selection with a plain arrow key moves to its edge.
                if !extend && caret.has_selection() {
                    let (start, end) = caret.range();
                    if let Some(pos) = match motion {
                        Motion::Left => Some(start),
                        Motion::Right => Some(end),
                        _ => None,
                    } {
                        return Caret {
                            cursor: pos,
                            anchor: pos,
                            goal_col: None,
                            primary: caret.primary,
                        };
                    }
                }
                let (pos, goal) = resolve_motion(
                    doc,
                    &view.folds,
                    caret,
                    motion,
                    wrap,
                    tab_width,
                    &self.settings.word_separators,
                );
                Caret {
                    cursor: pos,
                    anchor: if extend { caret.anchor } else { pos },
                    goal_col: goal,
                    primary: caret.primary,
                }
            })
            .collect();
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(carets);
        }
    }

    /// Put another caret one line above or below the outermost one, at the
    /// column it holds — the keyboard way to build a column of carets.
    /// A caret at the end of every line the selection covers.
    ///
    /// Per caret, like everything else here: a view holding three selections
    /// comes out with a caret on every line of all three. A caret with nothing
    /// selected has no lines to split and stays exactly as it is — the gesture
    /// is about a block of text, and a bare caret is not one.
    ///
    /// Bounded by the lines selected, which is what the user dragged over.
    pub(super) fn split_into_lines(&mut self, tab: TabId) {
        let Some(view) = self.views.get(&tab) else {
            return;
        };
        let Some(doc) = self.docs.get(view.doc) else {
            return;
        };
        let len = doc.len_chars();
        let mut out: Vec<Caret> = Vec::new();
        for caret in view.carets() {
            let (start, end) = caret.range();
            let (start, end) = (start.min(len), end.min(len));
            if start == end {
                out.push(*caret);
                continue;
            }
            let first = doc.text.char_to_line(start);
            let last = last_line_of(&doc.text, start, end);
            for line in first..=last {
                // The end of the line, or the end of the selection on the last
                // one: a drag that stopped mid-line was a drag to *there*.
                let (_, line_end) = doc.line_range(line);
                let pos = line_end.min(end).max(start);
                out.push(Caret {
                    cursor: pos,
                    anchor: pos,
                    goal_col: None,
                    primary: caret.primary && line == last,
                });
            }
        }
        if let Some(view) = self.views.get_mut(&tab) {
            view.set_carets(out);
        }
    }
}

/// Whether the clipboard still holds what was copied, however it ends its lines.
fn same_text(copied: &str, pasted: &str) -> bool {
    copied == pasted || document::plain(copied.to_string()) == document::plain(pasted.to_string())
}

/// Text from the clipboard, or a replacement, with its lines ended the way a
/// file's are.
pub(super) fn ended(text: String, ending: document::LineEnding) -> String {
    match ending {
        _ if !text.contains('\n') => text,
        document::LineEnding::Lf => text,
        _ => text.replace("\r\n", "\n").replace('\n', ending.as_str()),
    }
}
