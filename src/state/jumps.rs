//! Where you have been working, so back and forward take you there.
//!
//! One trail per window, and every entry on it is a *place you were working*
//! rather than a position the caret passed through. That distinction is the
//! whole feature: a list of positions fills up with the same line twenty times
//! and going back walks it one nudge at a time, which is a history nobody uses.
//!
//! A place is a **region** — `place_lines` of one file, a screenful or so. While the caret
//! stays inside one, there is one entry, and it follows the caret: the entry
//! always names the newest thing you did there, so going back returns to where
//! you *left off* rather than to where you first landed. Coming back to a
//! region you already have an entry for lifts that entry rather than adding a
//! second one, so an afternoon spent between two files is two entries, not two
//! hundred.
//!
//! **The head of the list is where you are.** Back and forward are a cursor
//! walking the list, and the entry the cursor is on is the place the caret is
//! in — which is what makes forward survive working at the destination: the
//! work merges into the entry you are standing on instead of pushing a new one
//! and dropping everything ahead.
//!
//! Passing through is free. When the caret leaves a region, that region stays
//! on the list only if it was worth stopping at, which is three things and no
//! table of actions:
//!
//! - **you edited there** — that is what working somewhere means;
//! - **you left in one big move** ([`JUMP_LINES`]), which is what a goto, a
//!   search hit, a click across the file or a tab switch *is*. Without this,
//!   the definition you jumped away from after three seconds of reading would
//!   not be somewhere back could reach, and that is the most important jump
//!   there is;
//! - **you were there longer than `place_dwell_ms`**, which catches creeping
//!   out of a region with the arrow keys.
//!
//! Otherwise the region is dropped as we leave it, so bouncing off a file on
//! the way somewhere else leaves nothing behind. Until it qualifies, the head
//! is `provisional`: it is where you are, and it is not yet somewhere to come
//! back to.
//!
//! Nothing here is proportional to the document or to the session. The list is
//! capped, the tests are line arithmetic, and the work per action is a lookup
//! of the head plus — only when the region changes, which is a jump — one pass
//! over a capped list.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::state::tab::TabId;

/// How far the caret has to move in one action for the place it left to be
/// worth keeping. Roughly a screenful: less than this and it was a step, not a
/// jump.
pub const JUMP_LINES: usize = 20;

/// The oldest entries fall off the front. A trail is a convenience, not a
/// record — nothing may grow with how long the editor has been running.
pub const LIMIT: usize = 128;

/// Where a place is. Two forms, because a place outlives the buffer it was in.
///
/// While the file is open the answer is an exact offset into that rope, moved
/// with every edit like any caret. Once the last view of it closes there is no
/// rope to be exact about, so the place becomes what a file on disk can be
/// asked for — a path and a line — and stops being remapped, exactly as
/// `places.bin` treats a file you are not looking at. One form at a time:
/// there is never an offset and a line saying different things.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum At {
    Open { view: TabId, pos: usize },
    Closed { path: PathBuf, line: usize },
}

/// One place you were working.
#[derive(Clone, Debug)]
pub struct Place {
    pub at: At,
    /// When the caret entered this region — what the dwell is measured
    /// against. Not touched while the entry follows the caret inside its own
    /// region: the question is how long you have been *here*.
    pub since: Instant,
    /// Whether the text was changed here. What `Go to Last Edit` walks, and on
    /// its own enough to keep the entry.
    pub edited: bool,
    /// The head, before it has earned its place. Dropped when the caret leaves
    /// it without editing, jumping or staying.
    pub provisional: bool,
}

impl Place {
    fn new(at: At, edited: bool) -> Place {
        Place {
            at,
            since: Instant::now(),
            edited,
            provisional: !edited,
        }
    }

}

/// The trail, and where on it we are.
#[derive(Clone, Debug, Default)]
pub struct Trail {
    /// Oldest first. `cursor` indexes the entry the caret is in — the head,
    /// unless back has been pressed — or `entries.len()` when the caret is in
    /// none of them and the whole trail is behind us, which is a trail read
    /// back from a session and one that has nothing on it yet.
    entries: Vec<Place>,
    cursor: usize,
}

/// What a caller has to be able to answer about an entry for the trail to
/// place the caret's region against it: is this entry that region?
///
/// A closure rather than data, because the answer needs the rope — the line an
/// offset is on — and the trail has no business holding one.
pub type Here<'a> = &'a dyn Fn(&Place) -> bool;

impl Trail {
    /// The caret is now at `at`, having moved `far` in one action, having
    /// `edited` on the way. Called once per outermost action, and the only way
    /// entries are made.
    ///
    /// `here` answers whether an entry is the region the caret is in, which is
    /// where `place_lines` is applied; `dwell` is `place_dwell_ms`, read from
    /// the settings of the window this trail belongs to.
    pub fn note(&mut self, at: At, here: Here, far: bool, edited: bool, dwell: Duration) {
        if let Some(head) = self.entries.get_mut(self.cursor) {
            if here(head) {
                // Still working in the same place: the entry follows the
                // caret, so what we come back to is where we left off. `since`
                // stays put — it is when we arrived here, not when we last
                // twitched.
                head.at = at;
                head.edited |= edited;
                if edited {
                    head.provisional = false;
                }
                return;
            }
        }
        // Leaving a region for another one. What was ahead was another branch
        // of the trail and is not on it any more, exactly as a browser does.
        self.entries.truncate(self.cursor + 1);
        if let Some(head) = self.entries.last() {
            let worth_keeping = head.edited || far || head.since.elapsed() >= dwell;
            if head.provisional && !worth_keeping {
                self.entries.pop();
            }
        }
        // Somewhere we have been before is lifted rather than repeated, so the
        // trail is the distinct places, most recent last. One pass over a
        // capped list, and only when the region changes.
        let lifted = self.entries.iter().rposition(here);
        let mut place = match lifted {
            Some(index) => {
                let mut place = self.entries.remove(index);
                place.at = at;
                place
            }
            None => Place::new(at, edited),
        };
        place.since = Instant::now();
        place.edited |= edited;
        // A place that was already on the trail keeps its footing: we are
        // standing in it again, not passing through it for the first time.
        place.provisional = lifted.is_none() && !edited;
        self.entries.push(place);
        self.trim();
        self.cursor = self.entries.len() - 1;
    }

    /// The place before this one, and the one after it.
    ///
    /// `reachable` says whether an entry is still somewhere this window can
    /// go: a place in a view it no longer holds — a tab dragged next door — is
    /// not, and is *dropped as it is walked past* rather than stepped onto. So
    /// one press moves one place, always, and a dead entry cannot answer a
    /// press with nothing happening.
    pub fn back(&mut self, reachable: Here) -> Option<&Place> {
        self.walk(true, &|_| true, reachable)
    }

    pub fn forward(&mut self, reachable: Here) -> Option<&Place> {
        self.walk(false, &|_| true, reachable)
    }

    /// The same, skipping the places in the file we are already in: what the
    /// modified chord walks. `mine` says whether an entry is in that file.
    pub fn back_across(&mut self, mine: Here, reachable: Here) -> Option<&Place> {
        self.walk(true, &|place| !mine(place), reachable)
    }

    pub fn forward_across(&mut self, mine: Here, reachable: Here) -> Option<&Place> {
        self.walk(false, &|place| !mine(place), reachable)
    }

    /// The last place text was changed, before this one: what `Go to Last
    /// Edit` walks. Pressing it again steps to the one before that, because
    /// the cursor is left where it landed.
    pub fn back_edited(&mut self, reachable: Here) -> Option<&Place> {
        self.walk(true, &|place| place.edited, reachable)
    }

    /// One step, in one direction, to the nearest place `want` accepts.
    ///
    /// The cursor moves only onto a place we are actually going to: an entry
    /// that is not reachable any more is removed here, as it is passed, and
    /// the walk carries on from where it was. Leaving the cursor on something
    /// unreachable and letting the caller retry is what put it on a place
    /// nobody had gone to, and made a press of forward do nothing.
    ///
    /// Bounded by the trail, which is capped, and only ever walked on a press.
    fn walk(&mut self, back: bool, want: Here, reachable: Here) -> Option<&Place> {
        let mut index = self.cursor;
        let found = loop {
            index = match back {
                true => index.checked_sub(1)?,
                false => index + 1,
            };
            if index >= self.entries.len() {
                return None;
            }
            if !reachable(&self.entries[index]) {
                self.entries.remove(index);
                // Everything above what went has slid down one, so the cursor
                // moves with it, and going forward the next candidate is now
                // *at* this index rather than after it.
                if self.cursor > index {
                    self.cursor -= 1;
                }
                if !back {
                    index -= 1;
                }
                continue;
            }
            if want(&self.entries[index]) {
                break index;
            }
        };
        self.step(found)
    }

    /// Going somewhere is deliberate, so the place being left stops being
    /// provisional: forward has to be able to return to it.
    fn step(&mut self, to: usize) -> Option<&Place> {
        if let Some(head) = self.entries.get_mut(self.cursor) {
            head.provisional = false;
        }
        self.cursor = to;
        self.entries.get(self.cursor)
    }

    /// Move every place in an open document along with an edit. A trail of
    /// stale offsets is the "lazy became wrong" failure, so they are mapped
    /// exactly the way the carets of every other view of that document are.
    pub fn remap(&mut self, mut f: impl FnMut(TabId, usize) -> Option<usize>) {
        for place in &mut self.entries {
            if let At::Open { view, pos } = &mut place.at {
                if let Some(moved) = f(*view, *pos) {
                    *pos = moved;
                }
            }
        }
    }

    /// A view is going. Every place in it either moves to another view of the
    /// same document, or — when that was the last one — becomes the file and
    /// the line it was on, so going back still reaches it and reopens it. A
    /// place with neither is a place in a buffer that no longer exists, and it
    /// goes with it.
    ///
    /// `settle` answers for one place, once, and returns `None` when there is
    /// nothing left to point at. Bounded by the capped list, on a keystroke
    /// that closes a tab.
    pub fn settle(&mut self, view: TabId, settle: impl Fn(usize) -> Option<At>) {
        let mut index = 0;
        let was = self.cursor;
        let mut cursor = was;
        self.entries.retain_mut(|place| {
            let kept = match place.at {
                At::Open { view: v, pos } if v == view => match settle(pos) {
                    Some(at) => {
                        place.at = at;
                        true
                    }
                    None => false,
                },
                _ => true,
            };
            if !kept && index <= was {
                cursor = cursor.saturating_sub(1);
            }
            index += 1;
            kept
        });
        // Clamped to the length, not to the last index: a cursor *past* the
        // end is the trail being entirely behind us, which closing a tab is
        // not news about.
        self.cursor = cursor.min(self.entries.len());
    }

    /// The trail as a session keeps it: the file and the line of every place
    /// there is a file for, oldest first.
    ///
    /// The offsets go, because the ropes go: what comes back next start is a
    /// file on disk and a line in it, which is what `At::Closed` already is.
    /// `line_of` answers for the places in an open document — the last moment
    /// anything can — and says nothing for a buffer with no file, which is a
    /// place that cannot outlive this run.
    pub fn saved(
        &self,
        line_of: impl Fn(TabId, usize) -> Option<(PathBuf, usize)>,
    ) -> Vec<(PathBuf, usize, bool)> {
        self.entries
            .iter()
            .filter_map(|place| {
                let (path, line) = match &place.at {
                    At::Open { view, pos } => line_of(*view, *pos)?,
                    At::Closed { path, line } => (path.clone(), *line),
                };
                Some((path, line, place.edited))
            })
            .collect()
    }

    /// And back again, with the whole of it *behind* you — the cursor past the
    /// end rather than on the newest place.
    ///
    /// Nothing has happened in this run yet, so the caret is in none of these
    /// places; a cursor on the newest one would claim it is standing there,
    /// and the first back would step over it to the one before. Past the end,
    /// the first back is last night's last place, which is the question this
    /// is here to answer.
    pub fn restored(places: Vec<(PathBuf, usize, bool)>) -> Trail {
        let entries: Vec<Place> = places
            .into_iter()
            .rev()
            .take(LIMIT)
            .rev()
            .map(|(path, line, edited)| Place {
                at: At::Closed { path, line },
                since: Instant::now(),
                edited,
                provisional: false,
            })
            .collect();
        let cursor = entries.len();
        Trail { entries, cursor }
    }

    /// A file moved. Every place filed under the old name is filed under the
    /// new one — the fifth rule, for the trail.
    pub fn moved(&mut self, from: &Path, to: &Path) {
        for place in &mut self.entries {
            if let At::Closed { path, .. } = &mut place.at {
                if path == from {
                    *path = to.to_path_buf();
                } else if let Ok(rest) = path.strip_prefix(from) {
                    *path = to.join(rest);
                }
            }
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

    /// The tests work in a made-up world of one file, where a place is a line
    /// number: `at(n)` is a place on line `n`, and two of them are the same
    /// region when they are within `REGION_LINES`.
    fn at(line: usize) -> At {
        At::Closed {
            path: PathBuf::from("/f"),
            line,
        }
    }

    fn line_of(place: &Place) -> usize {
        match &place.at {
            At::Closed { line, .. } => *line,
            At::Open { pos, .. } => *pos,
        }
    }

    /// The size of a place, in the tests' made-up world: `place_lines` as it
    /// ships, so the numbers here read the way the default behaves.
    const REGION: usize = 40;

    fn near(line: usize) -> impl Fn(&Place) -> bool {
        move |place: &Place| line_of(place).abs_diff(line) < REGION
    }

    /// The dwell the tests run with: none of them is about waiting, so a place
    /// is kept only when it was edited in or jumped away from.
    const NEVER: Duration = Duration::from_secs(3600);

    /// Everywhere is reachable in the tests' world of one file; the one test
    /// about a place that is not says so for itself.
    const ANY: &dyn Fn(&Place) -> bool = &|_| true;

    /// A jump away, then back. The trail is the two places, and the cursor
    /// walks between them.
    #[test]
    fn back_returns_to_the_place_you_jumped_from() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, false, NEVER);
        trail.note(at(500), &near(500), true, false, NEVER);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
        assert_eq!(trail.back(ANY).map(line_of), None);
        assert_eq!(trail.forward(ANY).map(line_of), Some(500));
        assert_eq!(trail.forward(ANY).map(line_of), None);
    }

    /// The thing this is for: a hundred little moves inside one function are
    /// one place, and it names where the caret got to, not where it came in.
    #[test]
    fn moving_about_one_place_is_one_entry() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, false, NEVER);
        trail.note(at(500), &near(500), true, false, NEVER);
        for line in 500..530 {
            trail.note(at(line), &near(line), false, true, NEVER);
        }
        assert_eq!(trail.entries.len(), 2);
        assert_eq!(line_of(&trail.entries[trail.cursor]), 529);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
        assert_eq!(trail.forward(ANY).map(line_of), Some(529));
    }

    /// Bouncing between two places does not fill the trail with them: the one
    /// you go back to is lifted, not repeated.
    #[test]
    fn returning_lifts_the_place_rather_than_repeating_it() {
        let mut trail = Trail::default();
        for _ in 0..5 {
            trail.note(at(10), &near(10), true, true, NEVER);
            trail.note(at(500), &near(500), true, true, NEVER);
        }
        assert_eq!(trail.entries.len(), 2);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
    }

    /// Passing through costs nothing: somewhere you did not edit, did not stay
    /// and did not leave in a jump is not somewhere you were.
    #[test]
    fn a_place_passed_through_is_not_kept() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, true, NEVER);
        // Landed at 500 and crept off it a line at a time, having done
        // nothing there: `far` is false and no time passed.
        trail.note(at(500), &near(500), false, false, NEVER);
        trail.note(at(560), &near(560), false, false, NEVER);
        assert_eq!(trail.entries.len(), 2, "10, and where we are now");
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
    }

    /// But leaving in one move is a jump, and the place jumped from is exactly
    /// what back is for — the definition you read for three seconds.
    #[test]
    fn a_place_left_in_one_jump_is_kept() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, true, NEVER);
        trail.note(at(500), &near(500), true, false, NEVER);
        trail.note(at(900), &near(900), true, false, NEVER);
        assert_eq!(trail.back(ANY).map(line_of), Some(500));
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
    }

    /// And so is an edit, at once: the moment you change something, this is
    /// somewhere you were working.
    #[test]
    fn a_place_edited_in_is_kept() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, true, NEVER);
        trail.note(at(500), &near(500), false, true, NEVER);
        trail.note(at(900), &near(900), false, false, NEVER);
        assert_eq!(trail.back(ANY).map(line_of), Some(500));
    }

    /// Going back and then working where you landed must not throw away what
    /// was ahead — the failure that makes forward useless. The work merges
    /// into the entry the cursor is standing on.
    #[test]
    fn working_where_you_went_back_to_keeps_the_way_forward() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, true, NEVER);
        trail.note(at(500), &near(500), true, true, NEVER);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
        trail.note(at(12), &near(12), false, true, NEVER);
        assert_eq!(trail.forward(ANY).map(line_of), Some(500));
    }

    /// Going somewhere *else* after going back is taking the other branch, and
    /// what was ahead goes.
    #[test]
    fn jumping_somewhere_else_after_going_back_drops_what_was_ahead() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, true, NEVER);
        trail.note(at(500), &near(500), true, true, NEVER);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
        trail.note(at(900), &near(900), true, true, NEVER);
        assert_eq!(trail.forward(ANY).map(line_of), None);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
    }

    /// The last edit is walked past the places that were only read.
    #[test]
    fn the_last_edit_skips_the_places_that_were_only_read() {
        let mut trail = Trail::default();
        trail.note(at(10), &near(10), true, true, NEVER);
        trail.note(at(500), &near(500), true, false, NEVER);
        trail.note(at(900), &near(900), true, false, NEVER);
        assert_eq!(trail.back_edited(ANY).map(line_of), Some(10));
        assert_eq!(trail.back_edited(ANY).map(line_of), None);
    }

    /// A trail read back from a session is all behind you: the first back is
    /// the last place you were, not the one before it.
    #[test]
    fn a_restored_trail_is_entirely_behind_you() {
        let places = vec![
            (PathBuf::from("/f"), 10, true),
            (PathBuf::from("/g"), 200, false),
        ];
        let mut trail = Trail::restored(places);
        assert_eq!(trail.forward(ANY).map(line_of), None, "nothing is ahead");
        assert_eq!(trail.back(ANY).map(line_of), Some(200));
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
        assert_eq!(trail.back(ANY).map(line_of), None);
    }

    /// And working somewhere after coming back does not overwrite the place
    /// the session left at the top: nothing was standing on it.
    #[test]
    fn working_after_a_restore_keeps_what_the_session_kept() {
        let places = vec![(PathBuf::from("/f"), 10, true)];
        let mut trail = Trail::restored(places);
        trail.note(at(900), &near(900), true, true, NEVER);
        assert_eq!(trail.entries.len(), 2);
        assert_eq!(trail.back(ANY).map(line_of), Some(10));
    }

    /// Closing a tab must not shuffle a cursor that is past the end: the
    /// trail being entirely behind you is not something a close is news
    /// about, and moving it would step over the newest place.
    #[test]
    fn settling_a_view_leaves_a_cursor_past_the_end_where_it_is() {
        let mut trail = Trail::restored(vec![
            (PathBuf::from("/f"), 10, true),
            (PathBuf::from("/g"), 200, false),
        ]);
        trail.settle(TabId(7), |_| None);
        assert_eq!(trail.back(ANY).map(line_of), Some(200));
    }

    /// A place this window cannot reach any more — a tab dragged into the
    /// window next door — is dropped as it is walked past, not stepped onto.
    /// One press moves one place, in both directions: the cursor landing on a
    /// dead entry made forward answer a press by doing nothing at all, and
    /// left the trail claiming the caret was somewhere it had never been.
    #[test]
    fn a_place_that_cannot_be_reached_is_walked_past() {
        let mut trail = Trail::default();
        for line in [10usize, 200, 400, 600] {
            trail.note(at(line), &near(line), true, true, NEVER);
        }
        // The middle two are gone from this window.
        let alive: &dyn Fn(&Place) -> bool =
            &|place| !matches!(line_of(place), 200 | 400);

        assert_eq!(trail.back(alive).map(line_of), Some(10), "one press, one place");
        assert_eq!(trail.entries.len(), 2, "and the dead ones are gone");
        assert_eq!(trail.forward(alive).map(line_of), Some(600));
        assert_eq!(trail.forward(alive).map(line_of), None);
        // Which is where we are: back from here is the place before it.
        assert_eq!(trail.back(alive).map(line_of), Some(10));
    }

    /// The same going forward, when the dead one is the entry a press would
    /// have landed on: it is removed and the press carries on to the next.
    #[test]
    fn forward_past_a_dead_place_still_moves() {
        let mut trail = Trail::default();
        for line in [10usize, 200, 400] {
            trail.note(at(line), &near(line), true, true, NEVER);
        }
        let all: &dyn Fn(&Place) -> bool = &|_| true;
        assert_eq!(trail.back(all).map(line_of), Some(200));
        assert_eq!(trail.back(all).map(line_of), Some(10));
        // 200 has gone while we were down here.
        let alive: &dyn Fn(&Place) -> bool = &|place| line_of(place) != 200;
        assert_eq!(
            trail.forward(alive).map(line_of),
            Some(400),
            "the press moves to the next place there is"
        );
        assert_eq!(trail.forward(alive).map(line_of), None);
    }

    #[test]
    fn the_trail_is_capped() {
        let mut trail = Trail::default();
        for n in 0..LIMIT * 2 {
            let line = n * REGION * 2;
            trail.note(at(line), &near(line), true, true, NEVER);
        }
        assert!(trail.entries.len() <= LIMIT);
    }
}
