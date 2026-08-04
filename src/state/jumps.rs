//! Where the caret has been, so the mouse's back button can undo a jump.
//!
//! Two lists, because there are two questions. *Back* inside a file means the
//! place in this file the caret came from — the definition you jumped from, the
//! match you were reading before the search took you elsewhere. *Back* across
//! files means the tab you were in. So a view keeps a list of positions of its
//! own, and the program keeps one list of view-and-position across all of them;
//! plain back/forward walks the first, the modified chord walks the second.
//!
//! Both behave like a browser's: going back from the newest entry remembers
//! where you were, so forward returns there, and recording a new place after
//! going back drops the forward entries rather than branching.
//!
//! Nothing here is proportional to the document. A position is recorded only
//! when the caret *jumps* — moved far enough that the place it left is not on
//! screen any more — never per keystroke, and the list is capped, so a session
//! that runs all day holds the same number of entries as one that just started.

use crate::state::tab::TabId;

/// A place, across files: which view, and where in it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Jump {
    pub view: TabId,
    pub pos: usize,
}

/// How far the caret has to move within one view before the place it left is
/// worth remembering. Roughly a screenful: less than this and the old position
/// is still visible, so "go back" would look like nothing happened.
pub const JUMP_LINES: usize = 20;

/// The oldest entries fall off the front. A history is a convenience, not a
/// record — nothing may grow with how long the editor has been running.
const LIMIT: usize = 128;

#[derive(Clone, Debug)]
pub struct History<T> {
    /// Oldest first. Everything before `cursor` is behind us, everything from
    /// `cursor` on is ahead.
    entries: Vec<T>,
    cursor: usize,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        History {
            entries: Vec::new(),
            cursor: 0,
        }
    }
}

impl<T: Copy + PartialEq> History<T> {
    /// Remember a place that has just been left. Recording after going back
    /// abandons what was ahead: you took the other branch.
    pub fn record(&mut self, at: T) {
        self.entries.truncate(self.cursor);
        if self.entries.last() == Some(&at) {
            return;
        }
        self.entries.push(at);
        self.trim();
        self.cursor = self.entries.len();
    }

    /// The previous place, given where we are now — which is pushed on first
    /// when there is nothing ahead, so *forward* comes back to it.
    pub fn back(&mut self, now: T) -> Option<T> {
        if self.cursor == 0 {
            return None;
        }
        if self.cursor == self.entries.len() {
            self.entries.push(now);
            self.trim();
        }
        self.cursor -= 1;
        self.entries.get(self.cursor).copied()
    }

    pub fn forward(&mut self) -> Option<T> {
        if self.cursor + 1 >= self.entries.len() {
            return None;
        }
        self.cursor += 1;
        self.entries.get(self.cursor).copied()
    }

    /// Drop the entries that no longer mean anything — a view whose tab was
    /// closed — keeping the cursor pointing at the same place in what is left.
    /// Bounded by the length of the list, which is bounded by `LIMIT`.
    pub fn retain(&mut self, keep: impl Fn(&T) -> bool) {
        let mut index = 0;
        let was = self.cursor;
        let mut cursor = was;
        self.entries.retain(|entry| {
            let kept = keep(entry);
            if !kept && index < was {
                cursor -= 1;
            }
            index += 1;
            kept
        });
        self.cursor = cursor.min(self.entries.len());
    }

    /// Move every entry along with an edit. A history of stale offsets is the
    /// "lazy became wrong" failure, so the positions are mapped exactly the
    /// way the carets of every other view of that document are.
    pub fn remap(&mut self, mut f: impl FnMut(&mut T)) {
        for entry in &mut self.entries {
            f(entry);
        }
    }

    fn trim(&mut self) {
        while self.entries.len() > LIMIT {
            self.entries.remove(0);
            self.cursor = self.cursor.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_then_forward_returns_where_you_were() {
        let mut history: History<usize> = History::default();
        history.record(10);
        history.record(20);
        // At 30, having come from 20, having come from 10.
        assert_eq!(history.back(30), Some(20));
        assert_eq!(history.back(20), Some(10));
        assert_eq!(history.back(10), None);
        assert_eq!(history.forward(), Some(20));
        assert_eq!(history.forward(), Some(30));
        assert_eq!(history.forward(), None);
    }

    /// Recording after going back is taking the other branch: what was ahead
    /// is gone, rather than sitting there waiting to be walked into.
    #[test]
    fn recording_after_going_back_drops_what_was_ahead() {
        let mut history: History<usize> = History::default();
        history.record(10);
        history.record(20);
        assert_eq!(history.back(30), Some(20));
        // Jumping again from there: 30 is not somewhere forward leads back to.
        history.record(20);
        assert_eq!(history.forward(), None);
        assert_eq!(history.back(50), Some(20));
        assert_eq!(history.back(20), Some(10));
    }

    #[test]
    fn the_same_place_twice_is_one_entry() {
        let mut history: History<usize> = History::default();
        history.record(10);
        history.record(10);
        assert_eq!(history.back(20), Some(10));
        assert_eq!(history.back(10), None);
    }

    /// A closed tab's entries go, and the cursor still points at the entry it
    /// was pointing at — not at whatever slid into that index.
    #[test]
    fn dead_entries_are_dropped_without_moving_the_cursor() {
        let mut history: History<usize> = History::default();
        for pos in [1, 2, 3, 4] {
            history.record(pos);
        }
        assert_eq!(history.back(5), Some(4));
        assert_eq!(history.back(4), Some(3));
        // Behind the cursor and ahead of it.
        history.retain(|p| *p != 1 && *p != 5);
        assert_eq!(history.back(3), Some(2));
        assert_eq!(history.back(2), None);
        assert_eq!(history.forward(), Some(3));
        assert_eq!(history.forward(), Some(4));
        assert_eq!(history.forward(), None);
    }

    #[test]
    fn the_list_is_capped() {
        let mut history: History<usize> = History::default();
        for pos in 0..LIMIT * 2 {
            history.record(pos);
        }
        assert!(history.entries.len() <= LIMIT);
        assert_eq!(history.back(9999), Some(LIMIT * 2 - 1));
    }
}
