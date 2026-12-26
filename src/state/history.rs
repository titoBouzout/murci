//! What a buffer can be taken back through, and forward again.
//!
//! The two stacks are *private*, and everything that can be said about them is
//! said here. Three things have to agree at all times and each of them is a
//! quiet way to lose the user's work if it does not:
//!
//! - **What the stack weighs.** Kept as it changes rather than measured, or
//!   every keystroke would walk it — so every push, pop, join and drop has to
//!   move the number with it.
//! - **Which state the buffer is in.** A state is an id, minted here and never
//!   reused, and the buffer's file agrees with exactly one of them. Anything
//!   that lets a state go has to say so, or a buffer that can no longer reach
//!   its file will still claim to be it.
//! - **Which run is open.** Grouping is what makes a word typed one step
//!   rather than five, and it ends the moment anything else happens.
//!
//! None of that can be got right from outside, so from outside there is
//! nothing to get wrong: the stacks cannot be reached, only asked.

use std::time::{Duration, Instant};

use super::document::Edit;
use super::tab::{Caret, TabId};

/// How long a run of typing may pause before the next character starts a new
/// one. Long enough to think mid-sentence, short enough that coming back to a
/// buffer and carrying on is a separate thing to undo.
const GROUP_IDLE: Duration = Duration::from_millis(1200);

/// How many steps back one document keeps, and how many are let go at a time
/// when it is full — in a batch, so that a stack at the ceiling does not move
/// every element of a vector on every keystroke.
const MAX_STEPS: usize = 4096;
const STEPS_DROPPED: usize = 1024;

/// And what they may weigh, which is the ceiling that actually binds.
///
/// A count bounds a day of typing and nothing else: four thousand
/// transactions are a few hundred kilobytes when they are keystrokes and four
/// gigabytes when they are pastes of a megabyte, and a file being rewritten
/// under an open tab records one splice the size of the file every time it is
/// written.
///
/// Eight times what one document may write to `undo.bin`: what is kept in
/// memory should be more than what survives a restart, and both are per
/// document.
pub const MAX_HISTORY_BYTES: usize = 8 * crate::user::undo::MAX_DOC_BYTES;

/// What kind of continuous action an edit is part of.
///
/// Undo that steps one character at a time is undo nobody uses: a sentence
/// typed and then thought better of takes forty presses to take back. So a run
/// of the same kind of keystroke collapses into one transaction — but only a
/// run that really is continuous, which is what the other conditions in
/// [`History::record_as`] check.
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
    /// Dragging a colour around the wheel, which lands as a run of rewrites of
    /// the same literal and should take one press to undo. Not timed: the
    /// wheel is not the keyboard, so a drag that stops to look for a second is
    /// still the same drag, and what ends it is the wheel being closed.
    Picking,
    /// The file being rewritten under the buffer. Joins to another of itself
    /// and to nothing else, and — alone among these — without a clock: what
    /// separates two runs of typing is a pause, and nobody typed here. Two
    /// writes by a build with nothing from the user in between are one state
    /// the user never saw, so they are one step back to the text they last
    /// touched, whether the writes were a second or an hour apart.
    Reloading,
    /// What a save tidies by itself. A step of its own like [`Grouping::Alone`],
    /// and nobody typed it, so what had been undone can still be redone.
    Tidying,
}

impl Grouping {
    /// Whether a pause ends this run.
    ///
    /// True of the keyboard, where a pause is the only thing that separates
    /// two runs of typing. False where something else says when the run is
    /// over — the wheel closing, or the user doing anything at all between two
    /// writes of a file — and there a clock would cut one action into two for
    /// no reason the user could name.
    fn timed(self) -> bool {
        !matches!(self, Grouping::Picking | Grouping::Reloading)
    }
}

/// Whose carets a transaction carries, which is the whole of who may have them
/// back.
///
/// A document can be open in several views — a split, a second window, a
/// second tab onto it — and the carets in a transaction are *one* view's. Handing them to
/// whichever view happened to press Ctrl+Z moved that view's caret to wherever
/// somebody else was typing.
#[derive(Clone, Debug)]
pub enum Carets {
    /// The view that made the edit, where its carets were before it and where
    /// they were after. Only that view gets them back; every other view of the
    /// document follows the text, as it does for any edit it did not make.
    Of(TabId, Vec<Caret>, Vec<Caret>),
    /// Recorded by a view that no longer exists — a history read back from
    /// `undo.bin`. Nobody living can claim them, and they are the only
    /// surviving clue about where in the file the step was, so whoever asks
    /// gets them: otherwise undo after a restart leaves the caret at the top
    /// of the file while the text changes nine hundred lines below.
    Anyones(Vec<Caret>, Vec<Caret>),
    /// Nobody's. A reload is not something anybody typed, and the text moved
    /// under every view of the document at once, so every one of them follows
    /// it — including the one that pressed the key.
    Nobodys,
}

impl Carets {
    /// Where they were before the edit, and after it, whoever they belong to.
    /// What the grouping test compares, so that a run of typing is one step
    /// only while nothing has moved in between.
    pub fn before(&self) -> &[Caret] {
        match self {
            Carets::Of(_, before, _) | Carets::Anyones(before, _) => before,
            Carets::Nobodys => &[],
        }
    }

    pub fn after(&self) -> &[Caret] {
        match self {
            Carets::Of(_, _, after) | Carets::Anyones(_, after) => after,
            Carets::Nobodys => &[],
        }
    }

    /// Where to put this view's carets when the step is taken back, or `None`
    /// when they are not this view's to have — then it follows the text.
    ///
    /// An empty list is `None` too, whoever it belongs to: a view with no
    /// carets is not a view, and a transaction that carries none is saying
    /// nothing about where anybody should be standing.
    pub fn before_for(&self, view: TabId) -> Option<&[Caret]> {
        self.mine(view).map(|(before, _)| before)
    }

    /// The same going forward again.
    pub fn after_for(&self, view: TabId) -> Option<&[Caret]> {
        self.mine(view).map(|(_, after)| after)
    }

    fn mine(&self, view: TabId) -> Option<(&[Caret], &[Caret])> {
        let (before, after) = match self {
            Carets::Of(at, before, after) if *at == view => (before, after),
            Carets::Anyones(before, after) => (before, after),
            _ => return None,
        };
        (!before.is_empty() && !after.is_empty()).then_some((before, after))
    }

    /// Which view left them, when one did.
    fn owner(&self) -> Option<TabId> {
        match self {
            Carets::Of(view, _, _) => Some(*view),
            _ => None,
        }
    }

    fn set_before(&mut self, carets: Vec<Caret>) {
        match self {
            Carets::Of(_, before, _) | Carets::Anyones(before, _) => *before = carets,
            Carets::Nobodys => {}
        }
    }

    fn set_after(&mut self, carets: Vec<Caret>) {
        match self {
            Carets::Of(_, _, after) | Carets::Anyones(_, after) => *after = carets,
            Carets::Nobodys => {}
        }
    }
}

/// A group of edits undone and redone as a unit, plus the carets around them.
/// One keystroke through five carets is one transaction, so one undo puts all
/// five back — anything else and undo would walk backwards through an edit the
/// user experienced as a single action.
#[derive(Clone, Debug)]
pub struct Transaction {
    /// In the order they were applied: each one's `start` is in the
    /// coordinates that existed when it ran.
    pub edits: Vec<Edit>,
    pub carets: Carets,
    /// Which state of the buffer this leaves behind, so one can be named
    /// without comparing text. Minted by [`History`] and never reused, which
    /// is the whole point: the state after undoing twice and typing something
    /// else is *not* the state that was saved, even though the stack is the
    /// same height, and a counter is the only thing that can say so.
    ///
    /// Belongs to this run and is never written down — a history read back
    /// from `undo.bin` is renumbered as it is adopted.
    id: u64,
    /// What the edits weigh, kept beside them: it is asked for on every
    /// keystroke that records, undoes or redoes, and a transaction that has
    /// been joined into a hundred times must not be re-added every time.
    bytes: usize,
}

impl Transaction {
    /// A transaction of edits already applied. The id is minted when it is
    /// recorded — until then it is not a state the buffer has been in.
    pub fn new(carets: Carets, edits: Vec<Edit>) -> Transaction {
        Transaction {
            bytes: Transaction::weigh_edits(&edits)
                + Transaction::weigh_carets(carets.before())
                + Transaction::weigh_carets(carets.after()),
            edits,
            carets,
            id: 0,
        }
    }

    /// How many characters this added to the buffer, negative when it took
    /// more out than it put in. What says how long the text was *before* it
    /// ran, from a buffer that has already had it applied.
    pub fn chars_added(&self) -> isize {
        self.edits
            .iter()
            .map(|e| e.inserted.chars().count() as isize - e.removed.chars().count() as isize)
            .sum()
    }

    /// What this holds on the heap, near enough: the text it took out, the
    /// text it put in, and the carets around them. Everything else about a
    /// transaction is a handful of integers.
    ///
    /// The carets are counted because a view holds carets *plural*: an edit
    /// through ten thousand of them carries twenty thousand here, which is
    /// most of a megabyte with a splice of one character at each. Left out,
    /// the ceiling would measure the tenth of it that happens to be text.
    pub fn weight(&self) -> usize {
        self.bytes
    }

    fn weigh_edits(edits: &[Edit]) -> usize {
        edits
            .iter()
            .map(|e| std::mem::size_of::<Edit>() + e.removed.len() + e.inserted.len())
            .sum()
    }

    fn weigh_carets(carets: &[Caret]) -> usize {
        std::mem::size_of_val(carets)
    }

    /// The same, worked out from what is actually here rather than read off
    /// the number kept beside it. What the tests hold that number to.
    #[cfg(test)]
    fn measured(&self) -> usize {
        Transaction::weigh_edits(&self.edits)
            + Transaction::weigh_carets(self.carets.before())
            + Transaction::weigh_carets(self.carets.after())
    }
}

/// The two stacks, and everything that keeps them honest.
#[derive(Debug)]
pub struct History {
    /// Behind the caret, oldest first: the top is what the next undo takes.
    undo: Vec<Transaction>,
    /// Ahead of it, in the same order: the top is what the next redo puts
    /// back.
    redo: Vec<Transaction>,
    /// What [`History::undo`] weighs. See [`MAX_HISTORY_BYTES`].
    bytes: usize,
    /// The last state id handed out.
    next_id: u64,
    /// The state the buffer was in when it last agreed with its file, or `0`
    /// for "nothing had been done to it". `None` is a buffer that has never
    /// agreed with a file at all — unsaved text a session put back, which is
    /// modified from the first frame — and a buffer whose saved state has been
    /// let go of, which can no longer be returned to.
    saved: Option<u64>,
    /// The run in progress and when it was last added to.
    open_group: Option<(Grouping, Instant)>,
    /// Whether the bottom of this stack is still where the buffer started.
    /// False once [`History::trim`] has let a step go: undoing everything left
    /// then lands somewhere in the middle of the file's life, not at the text
    /// it was opened with — and a history kept for that text no longer
    /// describes anything reachable from here.
    from_the_start: bool,
}

/// A history nothing has happened in yet, in a buffer that is what its file
/// holds. That is what opening a file is, and it is the common case by a long
/// way; a buffer whose text was never in a file says so with
/// [`History::never_saved`].
impl Default for History {
    fn default() -> History {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
            bytes: 0,
            next_id: 0,
            saved: Some(0),
            open_group: None,
            from_the_start: true,
        }
    }
}

/// Put a run's next edits after the ones it has. One that carries straight on
/// from the last — the next letter of a word, the next Backspace, the same
/// colour picked again — becomes part of it: a word typed is one edit of a
/// word, not an allocation a letter kept until the file is closed.
fn join(run: &mut Vec<Edit>, mut next: Vec<Edit>) {
    if let ([new], Some(last)) = (next.as_mut_slice(), run.last_mut()) {
        let new_removed = new.removed.chars().count();
        if new.removed.is_empty()
            && !last.inserted.is_empty()
            && new.start == last.start + last.inserted.chars().count()
        {
            last.inserted.push_str(&new.inserted);
            return;
        }
        if new.start == last.start && !new.removed.is_empty() && new.removed == last.inserted {
            last.inserted = std::mem::take(&mut new.inserted);
            return;
        }
        if new.inserted.is_empty() && last.inserted.is_empty() {
            if new.start + new_removed == last.start {
                last.start = new.start;
                last.removed.insert_str(0, &new.removed);
                return;
            }
            if new.start == last.start {
                last.removed.push_str(&new.removed);
                return;
            }
        }
    }
    run.append(&mut next);
}

impl History {
    /// Behind the caret. Read to be written out, and to be counted in tests;
    /// there is no way to change it from here.
    pub fn steps(&self) -> &[Transaction] {
        &self.undo
    }

    /// And ahead of it.
    pub fn ahead(&self) -> &[Transaction] {
        &self.redo
    }

    /// Nothing has been done to this buffer, or nothing that is still here.
    pub fn is_empty(&self) -> bool {
        self.undo.is_empty() && self.redo.is_empty()
    }

    /// Whether a history kept for this file could still be taken on.
    ///
    /// Nothing to step back through, which means the text is what the buffer
    /// was opened with — and that is what a kept history describes. The redo
    /// stack may hold plenty: typing something and taking it back leaves the
    /// text exactly as it was found, and it is the commonest way of arriving
    /// here. Anything *behind* the caret is a step this run made, and one from
    /// last time would have to go underneath it; the way back is still there,
    /// so [`History::adopt`] is not what to do with it.
    ///
    /// And only while the bottom of the stack is still where the buffer
    /// started: once a step has been let go of, undoing everything left does
    /// not arrive at the text a kept history is about.
    pub fn can_adopt(&self) -> bool {
        self.undo.is_empty() && self.from_the_start
    }

    /// Which state the buffer is in: the id of the transaction on top of the
    /// undo stack, or `0` when nothing has been done to it.
    pub fn state(&self) -> u64 {
        self.undo.last().map(|tx| tx.id).unwrap_or(0)
    }

    /// The state a redo would leave the buffer in, when there is one to do.
    pub fn next_state(&self) -> Option<u64> {
        self.redo.last().map(|tx| tx.id)
    }

    /// Whether the buffer is in the state its file holds.
    pub fn is_saved(&self) -> bool {
        self.saved == Some(self.state())
    }

    /// This is what the file holds now. Said after a save lands, after a
    /// reload, and anywhere else the two are known to agree.
    pub fn mark_saved(&mut self) {
        self.saved = Some(self.state());
    }

    /// A named state is what the file holds — the state a save was dispatched
    /// in, arriving back when the write lands. Anything typed while it was in
    /// flight is a later state, so the buffer stays modified; undoing back to
    /// this one is clean again.
    pub fn saved_in(&mut self, state: u64) {
        self.saved = Some(state);
    }

    /// This buffer has never agreed with a file: unsaved text a session put
    /// back, whose way back to what the file holds is not in here.
    pub fn never_saved(&mut self) {
        self.saved = None;
    }

    /// Record a transaction whose edits were already applied, saying what kind
    /// of run it belongs to. A multi-caret edit has to apply each caret's
    /// splice before the next caret's offsets can be read, so it applies as it
    /// goes and records at the end.
    ///
    /// It joins the transaction already at the top of the history when all of
    /// these hold, and starts a new one otherwise:
    ///
    /// - it is the same kind of run, and a kind that groups at all;
    /// - the carets it started from are exactly the carets the last one left
    ///   behind, so nothing was clicked, moved or selected in between — this is
    ///   also what keeps a group from spanning two different places in the file;
    /// - it arrived within [`GROUP_IDLE`] of the last one, unless the run is
    ///   one that does not answer to a clock;
    /// - the run has not already reached the ceiling.
    ///
    /// The result is that a word typed is one undo, a word typed after a pause
    /// is two, and typing here and then over there is two wherever the pause
    /// fell.
    pub fn record_as(&mut self, mut tx: Transaction, group: Grouping) {
        let now = Instant::now();
        self.next_id += 1;
        tx.id = self.next_id;
        let joins = !matches!(group, Grouping::Alone | Grouping::Tidying)
            && self.open_group.is_some_and(|(kind, at)| {
                kind == group && (!group.timed() || now.duration_since(at) < GROUP_IDLE)
            })
            && self.undo.last().is_some_and(|last| {
                // A run that has already reached the ceiling stops taking
                // more. Joining is what makes one action out of many, and
                // `trim` never drops the newest step — so a run that goes on
                // for ever is a step that grows for ever and can never be let
                // go of. Ending it here leaves an ordinary step behind, which
                // the ceiling can then drop like any other.
                last.bytes <= MAX_HISTORY_BYTES
                    // And a run belongs to one view. Two views of a file start
                    // with the same carets — a cloned tab does exactly that —
                    // so typing in one and then in the other can leave the
                    // carets agreeing across the two, and without this the
                    // second view's edit would join a transaction that says it
                    // is the first view's. One step, two typists, and undo
                    // owed to somebody who did not press the key.
                    && last.carets.owner() == tx.carets.owner()
                    && last.carets.after() == tx.carets.before()
            });
        self.open_group = Some((group, now));
        match group {
            Grouping::Tidying => self.keep_redo_past(&tx.edits),
            _ => self.redo.clear(),
        }
        if joins {
            let id = tx.id;
            let last = self.undo.last_mut().expect("checked by `joins`");
            // What the join adds, and what it replaces: the carets this step
            // ends at become the run's, so the ones it ended at before are not
            // held any more. Arithmetic rather than a fresh measure, because
            // measuring walks the edits and a run of typing joins once per
            // keystroke — the walk would grow with the run.
            let tail = last.edits.len().saturating_sub(1);
            let was = Transaction::weigh_edits(&last.edits[tail..]) as isize;
            join(&mut last.edits, tx.edits);
            let delta = Transaction::weigh_edits(&last.edits[tail..]) as isize - was
                + Transaction::weigh_carets(tx.carets.after()) as isize
                - Transaction::weigh_carets(last.carets.after()) as isize;
            last.carets.set_after(tx.carets.after().to_vec());
            last.bytes = last.bytes.saturating_add_signed(delta);
            // A joined transaction leaves the buffer somewhere it has not been
            // before, so it is a new state even though the stack is the same
            // height. Without this, typing a second character into a run that
            // was saved after the first would read as saved.
            last.id = id;
            self.bytes = self.bytes.saturating_add_signed(delta);
            self.trim();
            return;
        }
        self.bytes += tx.weight();
        self.undo.push(tx);
        self.trim();
    }

    /// The next step forward starts by taking these edits back, so it goes from
    /// the text they left to the very text it went to before.
    fn keep_redo_past(&mut self, edits: &[Edit]) {
        let Some(next) = self.redo.last_mut() else { return };
        let moved = crate::state::document::Moved::by(edits);
        let before = next
            .carets
            .before()
            .iter()
            .map(|caret| Caret { anchor: moved.map(caret.anchor), cursor: moved.map(caret.cursor), ..*caret })
            .collect();
        next.carets.set_before(before);
        next.edits.splice(0..0, edits.iter().rev().map(Edit::inverse));
        next.bytes = Transaction::weigh_edits(&next.edits)
            + Transaction::weigh_carets(next.carets.before())
            + Transaction::weigh_carets(next.carets.after());
    }

    /// Whether the step that left the buffer at `state` is still done.
    pub fn stands(&self, state: u64) -> bool {
        self.undo.iter().any(|tx| tx.id == state)
    }

    /// Add edits already applied to the step the buffer is in, when that is
    /// still `state`: something that belongs to an action but arrived after
    /// it. `false` leaves the caller to record a step of its own.
    ///
    /// Not once that state is what the file holds: it is a name for that text.
    pub fn extend(&mut self, state: u64, edits: &[Edit]) -> bool {
        if self.state() != state || self.saved == Some(state) || !self.redo.is_empty() {
            return false;
        }
        let Some(last) = self.undo.last_mut() else { return false };
        let was = last.weight();
        last.edits.extend_from_slice(edits);
        let moved = crate::state::document::Moved::by(edits);
        let after = last
            .carets
            .after()
            .iter()
            .map(|caret| Caret { anchor: moved.map(caret.anchor), cursor: moved.map(caret.cursor), ..*caret })
            .collect();
        last.carets.set_after(after);
        last.bytes = Transaction::weigh_edits(&last.edits)
            + Transaction::weigh_carets(last.carets.before())
            + Transaction::weigh_carets(last.carets.after());
        self.next_id += 1;
        last.id = self.next_id;
        self.bytes = self.bytes - was + last.weight();
        self.trim();
        true
    }

    /// Take one step back: the carets it was recorded with, and the edits that
    /// undo it, in the order they must be applied. The caller owns the text
    /// and is what applies them.
    pub fn back(&mut self) -> Option<(Carets, Vec<Edit>)> {
        // Undoing ends the run being typed: the next character starts a
        // transaction of its own rather than joining the one just taken back.
        self.open_group = None;
        let tx = self.undo.pop()?;
        debug_assert!(self.bytes >= tx.weight(), "the running total drifted");
        self.bytes = self.bytes.saturating_sub(tx.weight());
        // Undoing runs the inverses backwards: the last edit applied is the
        // first one taken back, or the offsets underneath it have moved.
        let undone: Vec<Edit> = tx.edits.iter().rev().map(Edit::inverse).collect();
        let carets = tx.carets.clone();
        self.redo.push(tx);
        Some((carets, undone))
    }

    /// And one step forward again.
    pub fn forward(&mut self) -> Option<(Carets, Vec<Edit>)> {
        self.open_group = None;
        let tx = self.redo.pop()?;
        self.bytes += tx.weight();
        let (carets, edits) = (tx.carets.clone(), tx.edits.clone());
        self.undo.push(tx);
        Some((carets, edits))
    }

    /// End the run in progress: the next edit starts a step of its own.
    ///
    /// What a pause does for typing, said by the thing that knows — the wheel
    /// closing ends a drag, whether it was a second long or a minute.
    pub fn end_run(&mut self) {
        self.open_group = None;
    }

    /// Take on a history that was kept for this file — from `undo.bin`, or
    /// from a tab of this file that was closed earlier in this run.
    ///
    /// The states in it were named by the run that made them, and this run has
    /// its own names, so they are renumbered as they arrive: one pass over a
    /// stack already bounded by what may be stored. Two histories from two
    /// runs could otherwise agree about an id and disagree about what text it
    /// means.
    ///
    /// Whether the buffer agrees with its file is the caller's to say and is
    /// not changed by this: taking on a history does not move a single
    /// character of the text.
    ///
    /// The redo stack that comes with it is kept only when this buffer has
    /// none of its own. A run undone in this session is ahead of the text that
    /// is here, and what was ahead of it in another one is not — they are two
    /// futures for the same past, and the one the user made a minute ago is
    /// the one they can still see the point of.
    pub fn adopt(&mut self, mut undo: Vec<Transaction>, mut redo: Vec<Transaction>) {
        // Under an empty undo stack only: what is taken on describes the text
        // the buffer was opened with, and anything behind the caret would have
        // to go on top of it. `can_adopt` is what the caller checks.
        debug_assert!(self.can_adopt(), "a history is taken on, not merged");
        if !self.redo.is_empty() {
            redo.clear();
        }
        // Only what is taken on is renumbered. A step this session made has a
        // name already, and something may be holding it — the state a save
        // went out in is a name, and renaming it would leave the file's own
        // text reading as unsaved work.
        let mut id = self.next_id;
        for tx in undo.iter_mut().chain(redo.iter_mut()) {
            id += 1;
            tx.id = id;
        }
        self.next_id = id;
        self.undo = undo;
        if !redo.is_empty() {
            self.redo = redo;
        }
        self.bytes = self.undo.iter().map(Transaction::weight).sum();
        self.open_group = None;
        self.trim();
    }

    /// Throw it away: it describes text this buffer no longer holds.
    pub fn forget(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.bytes = 0;
        self.open_group = None;
        // Nothing has been let go of from a stack that no longer exists. What
        // stops a buffer whose text was thrown away from taking on a history
        // is `Document::replaced`, which is about the text and not the stack.
        self.from_the_start = true;
    }

    /// Let go of the oldest steps until the history fits — in steps and in
    /// bytes. An editor left open for days must not grow for ever.
    ///
    /// The newest step is never dropped, even when it is over the ceiling on
    /// its own. A ceiling that leaves the user unable to take back the paste
    /// that hit it takes away the one step they are most likely to want; what
    /// keeps that from becoming a hole is that a run stops joining at the same
    /// ceiling, so the newest step cannot grow without end.
    ///
    /// Only the undo stack is measured. The redo stack cannot grow on its own
    /// — it fills only with steps taken off this one, and recording anything
    /// empties it.
    fn trim(&mut self) {
        let mut drop = 0;
        if self.undo.len() > MAX_STEPS {
            drop = STEPS_DROPPED;
        }
        let mut bytes = self.bytes;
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
        self.bytes = bytes;
        // And the bottom of the stack is no longer where the buffer began, so
        // a history kept for the text it was opened with describes nothing
        // this stack can reach any more.
        self.from_the_start = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caret(at: usize) -> Caret {
        Caret {
            cursor: at,
            anchor: at,
            goal_col: None,
            primary: true,
        }
    }

    fn insert(at: usize, text: &str) -> Edit {
        Edit {
            start: at,
            removed: String::new(),
            inserted: text.into(),
        }
    }

    fn typed(view: TabId, at: usize, text: &str) -> Transaction {
        Transaction::new(
            Carets::Of(view, vec![caret(at)], vec![caret(at + text.chars().count())]),
            vec![insert(at, text)],
        )
    }

    /// The running total is the invariant this type exists to hold: it is what
    /// the ceiling is measured against, and every push, join, pop and drop has
    /// to move it. Nothing outside can touch the stacks, so this is the whole
    /// of what has to be checked.
    #[test]
    fn what_the_stack_weighs_is_what_it_holds() {
        let view = TabId(1);
        let mut h = History::default();
        let weighed = |h: &History| h.steps().iter().map(Transaction::measured).sum::<usize>();

        h.record_as(typed(view, 0, "hello"), Grouping::Alone);
        assert_eq!(h.bytes, weighed(&h));
        // Joined into.
        h.record_as(typed(view, 5, "a"), Grouping::Typing);
        h.record_as(typed(view, 6, "b"), Grouping::Typing);
        assert_eq!(h.steps().len(), 2, "the run joined");
        assert_eq!(h.bytes, weighed(&h));
        // Back and forward.
        h.back();
        assert_eq!(h.bytes, weighed(&h));
        h.forward();
        assert_eq!(h.bytes, weighed(&h));
        // Emptied.
        h.forget();
        assert_eq!(h.bytes, 0);
        assert!(h.is_empty());
        // And taken on from somewhere else.
        h.adopt(vec![typed(view, 0, "one"), typed(view, 3, "two")], vec![]);
        assert_eq!(h.bytes, weighed(&h));
    }

    /// A history nothing has happened in is a buffer that is what its file
    /// holds — that is what opening a file is. Getting this wrong the other
    /// way says every freshly opened file has unsaved work in it.
    #[test]
    fn a_history_nothing_has_happened_in_is_saved() {
        let mut h = History::default();
        assert!(h.is_saved());
        h.record_as(typed(TabId(1), 0, "x"), Grouping::Alone);
        assert!(!h.is_saved());
        h.back();
        assert!(h.is_saved(), "back where the file is");

        // And text that was never in a file says so.
        let mut h = History::default();
        h.never_saved();
        assert!(!h.is_saved());
        h.record_as(typed(TabId(1), 0, "x"), Grouping::Alone);
        h.back();
        assert!(!h.is_saved(), "there is no state here the file holds");
    }

    /// The carets are part of what a step holds. A view holds carets plural,
    /// so a step through ten thousand of them carries twenty thousand — most
    /// of a megabyte with a splice of one character at each, and none of it
    /// text. A ceiling that measured only the text would let a hundred of
    /// those through without noticing.
    #[test]
    fn what_a_step_weighs_counts_its_carets() {
        let view = TabId(1);
        let many: Vec<Caret> = (0..10_000).map(|n| caret(n * 4)).collect();
        let tx = Transaction::new(
            Carets::Of(view, many.clone(), many.clone()),
            vec![insert(0, "x")],
        );
        assert!(
            tx.weight() > 20_000 * std::mem::size_of::<Caret>(),
            "the carets are in it: {}",
            tx.weight()
        );
        assert_eq!(tx.weight(), tx.measured());

        // And a run that joins keeps the number right as the carets it ends
        // at are replaced: the ones it ended at before are not held any more.
        let mut h = History::default();
        h.record_as(
            Transaction::new(Carets::Of(view, many.clone(), many.clone()), vec![insert(0, "a")]),
            Grouping::Typing,
        );
        h.record_as(
            Transaction::new(Carets::Of(view, many, vec![caret(0)]), vec![insert(1, "b")]),
            Grouping::Typing,
        );
        assert_eq!(h.steps().len(), 1, "one run");
        assert_eq!(
            h.bytes,
            h.steps().iter().map(Transaction::measured).sum::<usize>(),
            "and what it weighs is what it holds"
        );
    }

    /// A history is taken on when there is nothing behind the caret, which is
    /// where the buffer holds the text it was opened with — whether nothing
    /// has happened in it, or everything that did has been taken back. Not
    /// once a step has been let go of, though: undoing everything left then
    /// lands in the middle of the file's life rather than at its beginning.
    #[test]
    fn what_can_still_be_taken_on() {
        let view = TabId(1);
        let mut h = History::default();
        assert!(h.can_adopt(), "nothing has happened");

        h.record_as(typed(view, 0, "a"), Grouping::Alone);
        assert!(!h.can_adopt(), "a step behind the caret is in the way");
        h.back();
        assert!(h.can_adopt(), "taken back, so the text is as it was found");
        assert!(!h.ahead().is_empty(), "with its own future still ahead of it");

        // What it takes on goes behind the caret; what this run undid stays
        // ahead of it, and the other run's future is dropped.
        let mine = h.ahead()[0].id;
        h.adopt(
            vec![Transaction::new(Carets::Nobodys, vec![insert(0, "last night")])],
            vec![Transaction::new(Carets::Nobodys, vec![insert(0, "theirs")])],
        );
        assert_eq!(h.steps().len(), 1);
        assert_eq!(h.ahead().len(), 1);
        assert_eq!(h.ahead()[0].id, mine, "this run's future, and its name");

        // And a trim takes the offer away for good.
        let mut h = History::default();
        let big = "x".repeat(MAX_HISTORY_BYTES / 2);
        for _ in 0..4 {
            h.record_as(
                Transaction::new(Carets::Nobodys, vec![insert(0, &big)]),
                Grouping::Alone,
            );
        }
        while h.back().is_some() {}
        assert!(
            !h.can_adopt(),
            "the bottom of the stack is not where the buffer began"
        );
    }

    /// A history from another run names its states in that run's numbers, and
    /// two runs would otherwise agree about an id and disagree about what text
    /// it means.
    #[test]
    fn a_history_taken_on_is_renumbered() {
        let view = TabId(1);
        let mut h = History::default();
        h.record_as(typed(view, 0, "here"), Grouping::Alone);
        let ours = h.state();
        // Taken on by a buffer that has done nothing since it was opened,
        // which is the only buffer one may be taken on by.
        h.forget();

        let mut theirs = Transaction::new(Carets::Nobodys, vec![insert(0, "there")]);
        theirs.id = ours;
        h.adopt(vec![theirs], vec![]);
        assert_ne!(h.state(), ours, "not a state this run has been in");
        assert_ne!(h.state(), 0);
    }

    /// The carets in a step are one view's, and only that view has them back.
    #[test]
    fn carets_are_given_back_only_to_the_view_that_left_them() {
        let (mine, theirs) = (TabId(1), TabId(2));
        let tx = typed(mine, 4, "x");
        assert_eq!(tx.carets.before_for(mine), Some(&[caret(4)][..]));
        assert_eq!(tx.carets.before_for(theirs), None, "not theirs to take");

        // A history from last time belongs to a view that is gone, so whoever
        // asks gets it.
        let old = Transaction::new(
            Carets::Anyones(vec![caret(4)], vec![caret(5)]),
            vec![insert(4, "x")],
        );
        assert!(old.carets.before_for(mine).is_some());
        assert!(old.carets.before_for(theirs).is_some());

        // And a reload is nobody's, so every view follows the text.
        let reload = Transaction::new(Carets::Nobodys, vec![insert(0, "whole file")]);
        assert_eq!(reload.carets.before_for(mine), None);
        assert_eq!(reload.carets.after_for(mine), None);
    }

    /// An empty caret list is nobody's, whoever it says it belongs to: a view
    /// with no carets is not a view, and setting none would leave one without.
    /// A reload written to `undo.bin` and read back comes through here.
    #[test]
    fn no_carets_are_not_carets_to_hand_over() {
        let view = TabId(1);
        let empty = Transaction::new(Carets::Anyones(Vec::new(), Vec::new()), vec![insert(0, "x")]);
        assert_eq!(empty.carets.before_for(view), None);
        assert_eq!(empty.carets.after_for(view), None);
    }

    /// A run belongs to one view. Two views of a file can be standing in the
    /// same place — a cloned tab starts that way — and typing in one and then
    /// the other would otherwise join into a step that says it belongs to
    /// whichever of them typed first.
    #[test]
    fn a_run_belongs_to_one_view() {
        let (here, there) = (TabId(1), TabId(2));
        let mut h = History::default();
        h.record_as(typed(here, 0, "a"), Grouping::Typing);
        assert_eq!(h.steps().len(), 1);

        // The other view is standing exactly where this one left off, and
        // types the same kind of character within the same run of time.
        h.record_as(typed(there, 1, "b"), Grouping::Typing);
        assert_eq!(h.steps().len(), 2, "two views, two steps");
        assert_eq!(h.steps()[0].carets.before_for(here), Some(&[caret(0)][..]));
        assert_eq!(h.steps()[1].carets.before_for(there), Some(&[caret(1)][..]));
        assert_eq!(h.steps()[1].carets.before_for(here), None);

        // And the first view carrying on with its own run still joins it.
        h.record_as(typed(here, 1, "c"), Grouping::Typing);
        h.record_as(typed(here, 2, "d"), Grouping::Typing);
        assert_eq!(h.steps().len(), 3, "one view, one run");
    }

    /// A history is bounded by what it weighs, not only by how many steps it
    /// is. Four thousand keystrokes are a few hundred kilobytes; four thousand
    /// pastes of a megabyte are four gigabytes, and a file rewritten under an
    /// open tab records a splice the size of the file every time it is
    /// written.
    #[test]
    fn a_history_is_bounded_by_what_it_weighs() {
        let view = TabId(1);
        let mut h = History::default();
        let big = "x".repeat(MAX_HISTORY_BYTES / 8);
        for n in 0..40 {
            h.record_as(
                Transaction::new(
                    Carets::Of(view, vec![caret(n)], vec![caret(n + 1)]),
                    vec![insert(0, &big)],
                ),
                Grouping::Alone,
            );
            assert!(
                h.bytes <= MAX_HISTORY_BYTES,
                "step {n}: {} bytes of history",
                h.bytes
            );
        }
        assert!(!h.is_empty(), "and there is still a history");
        assert_eq!(
            h.bytes,
            h.steps().iter().map(Transaction::measured).sum::<usize>()
        );
    }

    /// One step is never dropped for being too heavy. A ceiling that leaves
    /// the user unable to take back the paste that hit it takes away the one
    /// step they are most likely to want.
    #[test]
    fn the_newest_step_survives_a_ceiling_it_broke_on_its_own() {
        let mut h = History::default();
        let huge = "x".repeat(MAX_HISTORY_BYTES * 2);
        h.record_as(
            Transaction::new(Carets::Nobodys, vec![insert(0, &huge)]),
            Grouping::Alone,
        );
        assert_eq!(h.steps().len(), 1, "the step that broke the ceiling is kept");
        assert!(h.back().is_some(), "and can be taken back");
    }

    /// A run that never ends is a step that never stops growing. Joining
    /// makes one action out of many, and the newest step is never dropped —
    /// so without an end to the run, a file rewritten under an idle buffer all
    /// afternoon becomes one transaction the ceiling cannot touch.
    #[test]
    fn a_run_that_reaches_the_ceiling_stops_taking_more() {
        let mut h = History::default();
        let big = "x".repeat(MAX_HISTORY_BYTES / 4);
        for n in 0..12 {
            h.record_as(
                Transaction::new(Carets::Nobodys, vec![insert(0, &big)]),
                Grouping::Reloading,
            );
            assert!(
                h.bytes <= 2 * MAX_HISTORY_BYTES,
                "write {n}: {} bytes of history",
                h.bytes
            );
        }
        // The run ended and started again rather than growing without end, so
        // what is on the stack is a step the ceiling can let go of — which is
        // what it then did, twelve writes of a quarter of it leaving an
        // ordinary step behind rather than one three times the ceiling that
        // can never be dropped.
        assert!(!h.is_empty());
        assert_eq!(
            h.bytes,
            h.steps().iter().map(Transaction::measured).sum::<usize>()
        );
        assert!(h.back().is_some(), "and what is left is still a history");
    }

    /// A state that has been let go of cannot be returned to, and a buffer
    /// saved in it is modified for ever after. The state a file was opened in
    /// is `0`, which is also what an empty stack reads as — so without this,
    /// undoing everything left after a trim would put the buffer at the bottom
    /// of a stack that no longer reaches the file and call it saved.
    #[test]
    fn a_saved_state_that_was_dropped_stops_being_the_saved_one() {
        let mut h = History::default();
        h.mark_saved();
        assert!(h.is_saved(), "as opened");
        let big = "x".repeat(MAX_HISTORY_BYTES / 4);
        for _ in 0..8 {
            h.record_as(
                Transaction::new(Carets::Nobodys, vec![insert(0, &big)]),
                Grouping::Alone,
            );
        }
        assert!(h.steps().len() < 8, "the oldest steps went");
        while h.back().is_some() {}
        assert!(h.steps().is_empty());
        assert!(
            !h.is_saved(),
            "the bottom of what is left is not the text the file holds"
        );
    }

    /// A run ends when anything else happens, which is what keeps one press
    /// one undo without letting a whole session become one step.
    #[test]
    fn a_run_ends_when_something_else_happens() {
        let view = TabId(1);
        let mut h = History::default();
        h.record_as(typed(view, 0, "a"), Grouping::Typing);
        h.record_as(typed(view, 1, "b"), Grouping::Typing);
        assert_eq!(h.steps().len(), 1, "one run");

        // A different kind of edit does not join a run of typing.
        h.record_as(typed(view, 2, "\n"), Grouping::Alone);
        assert_eq!(h.steps().len(), 2);

        // Nor does typing somewhere else: the carets it started from are not
        // the ones the last step left behind.
        h.record_as(typed(view, 3, "c"), Grouping::Typing);
        h.record_as(typed(view, 90, "d"), Grouping::Typing);
        assert_eq!(h.steps().len(), 4);

        // And undoing ends the run, so the next character is its own step.
        h.back();
        h.record_as(typed(view, 3, "e"), Grouping::Typing);
        assert_eq!(h.steps().len(), 4, "one taken off, one put on");
    }
}
