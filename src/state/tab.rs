//! Tabs are *views*, documents are *data*. Two tabs can show one file with
//! independent cursors, and an edit in either shows instantly in the other
//! because there is only one rope.

use std::collections::HashMap;

use crate::tabs::TabContent;
use crate::workers::lsp::Ask;

use super::derived::Derived;
use super::document::DocId;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct TabId(pub u64);

pub struct Tab {
    pub id: TabId,
    /// An immutable descriptor. All mutable view state lives in `AppState.views`,
    /// which is what keeps the render pass a pure function.
    pub content: Box<dyn TabContent>,
    /// Kept by what closes many tabs at once.
    pub is_pinned: bool,
    /// Which of its window's groups it is in.
    pub group: super::groups::GroupId,
}

/// One insertion point and the anchor its selection grew from. A view holds a
/// list of these; a single caret is just the list of length one, so there is no
/// second code path for "the simple case".
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Caret {
    /// Character index of the caret itself — where typing lands.
    pub cursor: usize,
    /// Character index of the selection anchor; equal to `cursor` when empty.
    pub anchor: usize,
    /// Remembered column of the screen for vertical movement across short lines. Per caret,
    /// because two carets moving down together each remember their own column.
    pub goal_col: Option<usize>,
    /// The one the view scrolls to follow and the status bar reports. Exactly
    /// one caret in a view carries it.
    pub primary: bool,
}

impl Caret {
    pub fn at(pos: usize) -> Self {
        Caret {
            cursor: pos,
            anchor: pos,
            goal_col: None,
            primary: true,
        }
    }

    /// Low and high end of the selection, in document order.
    pub fn range(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    /// The caret as it stands after `delta` characters were inserted (or
    /// removed, when negative) somewhere before it.
    pub fn shifted(&self, delta: isize) -> Self {
        Caret {
            cursor: self.cursor.saturating_add_signed(delta),
            anchor: self.anchor.saturating_add_signed(delta),
            ..*self
        }
    }

    pub fn clamped(&self, len: usize) -> Self {
        Caret {
            cursor: self.cursor.min(len),
            anchor: self.anchor.min(len),
            ..*self
        }
    }
}

/// Where else in this file the name the caret is standing in is used, as the
/// language server answered it — the dim underlines under the other places.
///
/// Derived, and it says what it was derived from: the run the caret was in and
/// the version of the buffer at the time. Both are checked before it is drawn
/// (`AppState::occurrences`), so a caret that moved off the word or an edit
/// that moved the text takes the underlines away in the same frame rather than
/// leaving them under whatever is there now. An answer of *nothing* is kept as
/// an empty list rather than thrown away: it is the difference between "not a
/// symbol, stop asking" and "not asked yet".
#[derive(Clone, Debug)]
pub struct Occurrences {
    /// The run of word characters the caret was in when it was asked.
    pub word: (usize, usize),
    pub version: u64,
    /// Character ranges, sorted and inside this document.
    pub ranges: Vec<(usize, usize)>,
}

/// A name on screen, and the scope of what the server says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meant {
    pub start: usize,
    pub end: usize,
    pub scope: &'static str,
}

/// Every place in this document the search on the shelf above it matches.
///
/// The one thing here that is proportional to the *document* rather than to
/// the screen, and it is asked for on purpose: "mark every match in the
/// minimap and down the scrollbar" is a question about the whole file, and
/// there is no answering it from the rows on screen. So it is paid for the way
/// everything expensive here is — once per edit, on a worker, off the UI
/// thread — and what draws it is still bounded by the pixels: the bands are
/// the matches inside the visible span, found by binary search, and the marks
/// down the rail are one lookup per pixel row rather than one per match.
///
/// It says what it was found with, because a `Derived`'s version only says
/// *which text*: a reply about the query that was in the box two keystrokes
/// ago is dropped by comparing these, not by the version, which has not moved.
#[derive(Clone, Debug, Default)]
pub struct Matches {
    pub query: crate::state::needle::Query,
    /// What a word ended at when it was looked for.
    pub separators: String,
    /// Where each match starts and ends, in characters and document order:
    /// disjoint, and of any width, since a pattern's matches are.
    pub at: Vec<(usize, usize)>,
    /// Whether the worker stopped at [`crate::workers::find::MAX`] matches.
    /// The bands and the marks are then true of the part of the file they are
    /// in, and the count says "at least".
    pub truncated: bool,
}

impl Matches {
    /// Whether this answer is about the question being asked now. The version
    /// guard is `Derived`'s; this is the other half of it.
    pub fn asks(&self, query: &crate::state::needle::Query, separators: &str) -> bool {
        self.query == *query && self.separators == separators
    }

    /// The matches inside `from..to`, as a slice: they are sorted and disjoint,
    /// so what a window touches is contiguous and found by two binary
    /// searches — the same shape `carets_touching` has, for the same reason.
    pub fn touching(&self, from: usize, to: usize) -> &[(usize, usize)] {
        let first = self.at.partition_point(|&(_, end)| end <= from);
        let last = self.at.partition_point(|&(start, _)| start < to);
        &self.at[first..last.max(first)]
    }
}

/// A view's standing with a server that puts off what it would draw: asked
/// again, but not for ever.
#[derive(Clone, Debug, Default)]
pub struct Decorated {
    /// Grows with each time it is worth asking again.
    pub round: u64,
    /// How often in a row, of each question: they are all put again together,
    /// and one that is answered says nothing for the others.
    refused: HashMap<Ask, u32>,
}

impl Decorated {
    /// Refusals in a row before the question waits for the text or the view to
    /// change.
    const PATIENCE: u32 = 10;

    pub fn turned_away(&mut self, kind: Ask) {
        let refused = self.refused.entry(kind).or_default();
        *refused += 1;
        if *refused <= Self::PATIENCE {
            self.round += 1;
        }
    }

    pub fn answered(&mut self, kind: Ask) {
        self.refused.remove(&kind);
    }
}

/// How much of a picture is seen, whatever the room for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framing {
    /// How many times as large as when all of it fits.
    pub zoom: f32,
    /// What of it is in the middle, as a part of its size.
    pub middle: egui::Vec2,
}

impl Default for Framing {
    fn default() -> Self {
        Framing { zoom: 1.0, middle: egui::Vec2::splat(0.5) }
    }
}

impl Framing {
    /// Larger by so many notches, or smaller. What is `under` stays where it is:
    /// so far from the middle, as a part of the picture when all of it fits.
    pub fn zoomed(self, notches: f32, under: egui::Vec2) -> Framing {
        let zoom = (self.zoom * 1.2f32.powf(notches)).clamp(0.1, 64.0);
        Framing { zoom, middle: self.middle + under * (1.0 / self.zoom - 1.0 / zoom) }
    }

    /// With no room left empty beside it while there is more to see, `room` being
    /// a part of the picture when all of it fits.
    pub fn within(self, room: egui::Vec2) -> Framing {
        let kept = |middle: f32, room: f32| {
            let half = (room / self.zoom / 2.0).min(0.5);
            middle.clamp(half, 1.0 - half)
        };
        Framing { middle: egui::vec2(kept(self.middle.x, room.x), kept(self.middle.y, room.y)), ..self }
    }
}

/// Per-tab editor view state. Authoritative: mutated only through `apply`.
#[derive(Clone, Debug)]
pub struct EditorView {
    pub doc: DocId,
    /// Sorted by position, never overlapping, never empty, with exactly one
    /// primary. `set_carets` is what enforces all four — nothing writes this
    /// field directly, which is why it is private.
    carets: Vec<Caret>,
    /// Where Select Next left the carets, and whether it was taking whole words.
    gathered: Option<(Vec<Caret>, bool)>,
    /// Which *line* the view starts at, counted in the lines the folds leave
    /// visible. Its fraction is what the top row is scrolled up by, in rows,
    /// which is how a smooth scroll lands between two of them.
    ///
    /// Wide enough for a pixel of a row to count millions of lines down.
    pub scroll_y: f64,
    /// And how many rows of that line are above the top edge — the part of a
    /// scroll that only wrapping can have. Zero unless this view wraps: with
    /// wrap off a line *is* a row, and there is nothing inside one to be
    /// scrolled past.
    ///
    /// Beside `scroll_y` rather than folded into it because they are two
    /// different questions and only one of them is answerable without the
    /// text: which line, which the folds settle, and how far into it, which
    /// needs the width the widget wraps at. Clamped where it is painted, so a
    /// line that has since been edited shorter cannot leave the view showing
    /// rows the line no longer has.
    pub scroll_row: usize,
    pub scroll_x: f32,
    /// How much of a picture it shows, where it shows one.
    pub framing: Framing,
    /// The lines it last asked the colours of, which is where it is looking.
    pub coloured: Option<super::highlights::Lines>,
    /// Whole rows of text the view showed last frame. Zero until it has been
    /// drawn once — a view that has never been on screen has no height.
    pub rows: usize,
    /// The furthest first-line the view may scroll to, reported by the editor
    /// with `rows` — it is the widget that knows where the text wraps, and
    /// therefore how many rows the end of the file takes. `-1` until it has
    /// been drawn once, which means "nobody has measured this yet" and leaves
    /// the clamp to the line count alone.
    pub tail: f64,
    /// How many columns wide the text area was last frame, reported with
    /// `rows` and for the same reason: it is the widget that knows what the
    /// gutter, the minimap and the rail left for the text, and therefore where
    /// word wrap breaks a line. Zero until it has been drawn once.
    ///
    /// The keyboard needs it because Up and Down step by a *visual row*, and
    /// under wrapping what a row is is a question about this view's width.
    pub cols: usize,
    /// Whether this view is following its caret: every frame it draws, a caret
    /// that is not on screen is scrolled back onto it.
    ///
    /// A mode, not a one-shot request. It is armed whenever a caret moves and
    /// whenever the editor lays the caret out in a view that had lost it, and
    /// it is disarmed by a scroll the *user* asked for — a wheel notch, a drag
    /// of the rail. So "the caret is on screen" survives things that move the
    /// text without moving the caret: word wrap toggled, the zoom changed, the
    /// window or the sidebar resized. A view scrolled away from its caret on
    /// purpose stays where it was put, and starts following again when the
    /// caret comes back into view.
    pub follow_cursor: bool,
    /// And whether that scroll should put the caret in the *middle* of the
    /// view rather than merely inside it.
    ///
    /// Following a caret normally moves as little as it can: typing off the
    /// bottom of the screen scrolls one line, because a page that jumped half
    /// its height every time you pressed Down would be unreadable. Arriving
    /// somewhere is the other case — Go To Line, a symbol picked out of a list,
    /// a definition jumped to — and there the line asked for should be where
    /// the eye already is, with its neighbours above and below it for context.
    /// Unlike `follow_cursor` this *is* a one-shot request — arriving happens
    /// once — and the scroll that answers it clears it.
    pub center_cursor: bool,
    /// How *this* view draws, where it has said anything — and `None`
    /// everywhere it has not.
    ///
    /// Word wrap, the minimap, the gutter, the whitespace dots: all of them
    /// are properties of the view you are reading through rather than of the
    /// editor, so one view of a document may be wrapped while another shows
    /// the same rope unwrapped beside it. A view starts with nothing to say
    /// and follows the settings; a toggle here is about *this* view and is
    /// never written back to `settings.json`, which is what a default is for.
    pub prefs: crate::user::session::ViewPrefs,
    /// The underlines the language server put under the name the caret is in.
    /// Per view, like the carets that decide it: two views of one file have
    /// their carets in two different names.
    pub occurrences: Option<Occurrences>,
    /// What the server would write on the lines last asked about, by the
    /// character each belongs after. Sorted, and moved with the text until the
    /// next answer replaces them.
    pub hints: Vec<(usize, String)>,
    /// What the names on those lines are, the same way.
    pub meant: Vec<Meant>,
    /// How often the server has put off saying either.
    pub decorated: Decorated,
    /// Every match of the search on the row above this view, when there is
    /// one. Per view rather than per document, because the question is: two
    /// views of one file may be looking for two different things, and one of
    /// them may not be looking for anything at all.
    pub matches: Derived<Matches>,
    /// The lines this view is hiding, and the map between what the document
    /// counts in and what the screen does. Per view for the same reason word
    /// wrap is: folding a function is a thing you do to the window you are
    /// reading through, not to the file.
    pub folds: super::fold::Folds,
    /// Each expand of the selection: the carets before it and after it, so a
    /// shrink retraces the steps while the carets are still what they left.
    pub grown: Vec<(Vec<Caret>, Vec<Caret>)>,
    /// What a server says holds the carets such a walk started from, in the
    /// version it was asked about.
    pub holding: Option<(u64, Vec<(usize, usize)>)>,
    /// The two names of each tag the last edit renamed, in the version it made:
    /// a name deleted whole has nothing left in the text to be found by.
    pub renaming: Option<(u64, Vec<TagNames>)>,
    /// Which of the names written on its screen are really there.
    pub names: Names,
}

/// Which names written in a view are files or folders, by how they are spelled.
#[derive(Clone, Debug, Default)]
pub struct Names {
    from: Option<NamesFrom>,
    found: std::collections::HashMap<String, bool>,
}

/// What names were looked up from. Any of it moving makes the answers old:
/// still drawn, and asked for again.
#[derive(Clone, Debug, PartialEq)]
pub struct NamesFrom {
    /// How often files have come and gone (`AppState::files_moved`).
    pub moved: u64,
    pub folders: Vec<std::path::PathBuf>,
    pub path: Option<std::path::PathBuf>,
}

impl NamesFrom {
    fn is(&self, moved: u64, folders: &[std::path::PathBuf], path: Option<&std::path::Path>) -> bool {
        self.moved == moved && self.folders == folders && self.path.as_deref() == path
    }
}

impl Names {
    /// Answers held before they are let go of, for a file read end to end.
    const KEPT: usize = 4096;

    pub fn is_there(&self, name: &str) -> bool {
        self.found.get(name) == Some(&true)
    }

    /// Those of `names` with no answer, or only an old one.
    pub fn unanswered<'a>(
        &self,
        names: impl Iterator<Item = &'a str>,
        moved: u64,
        folders: &[std::path::PathBuf],
        path: Option<&std::path::Path>,
    ) -> Vec<String> {
        let current = self.from.as_ref().is_some_and(|from| from.is(moved, folders, path));
        let mut asked: Vec<String> = names.filter(|name| !current || !self.found.contains_key(*name)).map(str::to_string).collect();
        asked.sort_unstable();
        asked.dedup();
        asked
    }

    pub fn accept(&mut self, from: NamesFrom, found: Vec<(String, bool)>) {
        if self.from.as_ref() != Some(&from) || self.found.len() > Self::KEPT {
            self.found.clear();
        }
        self.from = Some(from);
        self.found.extend(found);
    }

    /// One looked at by itself, which is newer than what is held.
    pub fn correct(&mut self, name: String, found: bool) {
        self.found.insert(name, found);
    }
}

/// The name a caret is in, and the one that answers it.
pub type TagNames = ((usize, usize), (usize, usize));

impl EditorView {
    pub fn new(doc: DocId) -> Self {
        EditorView {
            doc,
            carets: vec![Caret::at(0)],
            scroll_y: 0.0,
            scroll_row: 0,
            scroll_x: 0.0,
            framing: Framing::default(),
            coloured: None,
            rows: 0,
            tail: -1.0,
            cols: 0,
            follow_cursor: false,
            center_cursor: false,
            prefs: Default::default(),
            occurrences: None,
            hints: Vec::new(),
            decorated: Decorated::default(),
            meant: Vec::new(),
            matches: Derived::default(),
            folds: super::fold::Folds::default(),
            grown: Vec::new(),
            holding: None,
            renaming: None,
            gathered: None,
            names: Names::default(),
        }
    }

    /// Carry what the server said along with an edit to the text, which is
    /// `text` by now. Bounded by the lines it was asked about.
    pub fn move_decorations(&mut self, moved: &super::document::Moved, text: &ropey::Rope) {
        for (at, _) in &mut self.hints {
            *at = moved.map(*at);
        }
        let word = |from: usize, to: usize| {
            text.get_slice(from..to).is_some_and(|name| name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        };
        self.meant.retain_mut(|meant| {
            let was = meant.end - meant.start;
            // Text arriving right before a name pushes it along, and right
            // after it is more of the name when it reads as one.
            meant.start = moved.map(meant.start + 1).saturating_sub(1);
            let end = moved.map(meant.end).max(meant.start);
            let past = moved.map(meant.end + 1).saturating_sub(1);
            meant.end = if past > end && word(end, past) { past } else { end };
            let now = meant.end - meant.start;
            now > 0 && (now <= was || word(meant.start, meant.end))
        });
    }

    pub fn carets(&self) -> &[Caret] {
        &self.carets
    }

    /// What a session carries of this view: where it was looking, and how.
    pub fn session(&self, text: &ropey::Rope) -> crate::user::session::ViewSession {
        let (mut folds, mut told_folds) = self.folds.kept(text);
        folds.truncate(crate::user::session::MAX_FOLDS);
        told_folds.truncate(crate::user::session::MAX_FOLDS);
        crate::user::session::ViewSession {
            scroll_y: self.scroll_y,
            scroll_row: self.scroll_row,
            scroll_x: self.scroll_x,
            carets: self
                .carets
                .iter()
                .take(crate::user::session::MAX_CARETS)
                .map(|c| (c.anchor, c.cursor))
                .collect(),
            prefs: self.prefs.clone(),
            folds,
            told_folds,
        }
    }

    /// Put one back. Clamped to the document, because the file on disk may
    /// have changed since it was written — a caret past the end is a number
    /// from a file, not a place in this text.
    ///
    /// The folds are put back the same way: the head lines are what was
    /// written down, and each block is measured again against the text that is
    /// actually here.
    pub fn restore(
        &mut self,
        session: &crate::user::session::ViewSession,
        doc: &super::document::Document,
        tab_width: usize,
    ) {
        let len = doc.len_chars();
        if !session.folds.is_empty() {
            let heads: Vec<usize> = session
                .folds
                .iter()
                .copied()
                .take(crate::user::session::MAX_FOLDS)
                .collect();
            self.folds
                .set_heads(&doc.text, doc.version, tab_width, &heads);
        }
        if !session.told_folds.is_empty() {
            self.folds.restore_told(&doc.text, doc.version, &session.told_folds);
        }
        self.scroll_y = session.scroll_y.max(0.0);
        self.scroll_row = session.scroll_row;
        self.scroll_x = session.scroll_x.max(0.0);
        self.prefs = session.prefs.clone();
        let carets: Vec<Caret> = session
            .carets
            .iter()
            .take(crate::user::session::MAX_CARETS)
            .map(|(anchor, cursor)| Caret {
                anchor: (*anchor).min(len),
                cursor: (*cursor).min(len),
                goal_col: None,
                primary: false,
            })
            .collect();
        if !carets.is_empty() {
            self.set_carets(carets);
        }
        // The scroll is what was written, not wherever the caret would put it:
        // a view is restored to what it was showing.
        self.follow_cursor = false;
        self.center_cursor = false;
    }

    /// The caret the view follows. The invariants guarantee it exists.
    /// What comments are written with at the first carets, as many as a row of a
    /// menu asks about.
    pub fn comments_at_carets<'d>(&self, doc: &'d super::Document) -> impl Iterator<Item = std::borrow::Cow<'d, crate::syntax::Comments>> {
        const ASKED: usize = 64;
        let len = doc.text.len_chars();
        self.carets.iter().take(ASKED).map(move |caret| doc.comments_on(doc.text.char_to_line(caret.cursor.min(len))))
    }

    pub fn primary(&self) -> Caret {
        self.carets
            .iter()
            .copied()
            .find(|c| c.primary)
            .unwrap_or(self.carets[0])
    }

    pub fn cursor(&self) -> usize {
        self.primary().cursor
    }

    pub fn anchor(&self) -> usize {
        self.primary().anchor
    }

    /// Whether *any* caret has a selection — what Cut and Copy ask.
    pub fn has_selection(&self) -> bool {
        self.carets.iter().any(|c| c.has_selection())
    }

    /// Replace the caret list, restoring every invariant. Empty input keeps the
    /// caret where it was rather than leaving a view with nowhere to type.
    pub fn set_carets(&mut self, mut carets: Vec<Caret>) {
        if carets.is_empty() {
            return;
        }
        carets.sort_by_key(|c| c.range());
        let mut merged: Vec<Caret> = Vec::with_capacity(carets.len());
        for caret in carets {
            match merged.last_mut() {
                Some(prev) if overlapping(*prev, caret) => *prev = merge(*prev, caret),
                _ => merged.push(caret),
            }
        }
        if !merged.iter().any(|c| c.primary) {
            let last = merged.len() - 1;
            merged[last].primary = true;
        }
        self.carets = merged;
        self.follow_cursor = true;
    }

    /// The carets Select Next comes to.
    pub fn gather(&mut self, carets: Vec<Caret>, whole_word: bool) {
        self.set_carets(carets);
        self.gathered = Some((self.carets.clone(), whole_word));
    }

    /// Whether whole words are being taken, while the carets are where that left them.
    pub fn gathering(&self) -> Option<bool> {
        self.gathered.as_ref().filter(|(carets, _)| *carets == self.carets).map(|(_, whole_word)| *whole_word)
    }

    /// Collapse to a single caret, the way a plain click or a jump does.
    pub fn set_cursor(&mut self, pos: usize, extend: bool) {
        let anchor = if extend { self.anchor() } else { pos };
        self.carets = vec![Caret {
            cursor: pos,
            anchor,
            goal_col: None,
            primary: true,
        }];
        self.follow_cursor = true;
    }

    /// The caret a modified click here takes away.
    pub fn taken_away(&self, pos: usize) -> Option<usize> {
        let touched = |c: &Caret| (c.range().0..=c.range().1).contains(&pos);
        self.carets.iter().position(touched).filter(|_| self.carets.len() > 1)
    }

    /// Add a caret, or take away the one that is already there: a modified
    /// click on an existing caret — or anywhere inside its selection — removes
    /// it, which is how every editor spells "not that one". Never the last one,
    /// which would leave nowhere to type.
    pub fn toggle_caret(&mut self, pos: usize) {
        if let Some(index) = self.taken_away(pos) {
                self.carets.remove(index);
                if !self.carets.iter().any(|c| c.primary) {
                    let last = self.carets.len() - 1;
                    self.carets[last].primary = true;
                }
                self.follow_cursor = true;
                return;
            }
        let mut carets = self.carets.clone();
        for caret in &mut carets {
            caret.primary = false;
        }
        carets.push(Caret::at(pos));
        self.set_carets(carets);
    }

    /// Back to one caret — what Escape does. Returns whether anything changed,
    /// so Escape can fall through to whatever else it means.
    pub fn collapse(&mut self) -> bool {
        if self.carets.len() == 1 {
            return false;
        }
        self.carets = vec![self.primary()];
        self.follow_cursor = true;
        true
    }

    /// Keep every caret inside a document that changed under it.
    pub fn clamp(&mut self, len: usize) {
        let carets = self.carets.iter().map(|c| c.clamped(len)).collect();
        self.set_carets(carets);
        self.follow_cursor = false;
        self.center_cursor = false;
    }
}

/// Whether two carets, `a` before `b` in document order, are one place.
///
/// Sharing text is: typing through the same character twice is never what was
/// meant, and neither is deleting it twice. Sharing only a *boundary* is not,
/// unless one of them has nothing selected — a bare caret at 2 and a selection
/// starting at 2 are the same place to type, but the selections `0..2` and
/// `2..4` are two places, and they are exactly what Replace All and Select All
/// Occurrences hand over when the matches run up against each other.
///
/// Getting this wrong is silent and expensive: the two abutting selections
/// arrive as one spanning `0..4` with a replacement each, `Fill` takes
/// `parts[0]` and drops the rest, and `aaaa` replaced `aa` -> `b` comes out
/// `b` while the status line says two.
fn overlapping(a: Caret, b: Caret) -> bool {
    let (_, a_end) = a.range();
    let (b_start, _) = b.range();
    a_end > b_start || (a_end == b_start && (!a.has_selection() || !b.has_selection()))
}

/// Fuse two overlapping carets into the span they cover. The primary one — or
/// the later one when neither is — decides which end the caret sits at, so a
/// selection dragged into another keeps growing in the direction it was going.
fn merge(a: Caret, b: Caret) -> Caret {
    let lead = if b.primary { b } else { a };
    let start = a.range().0.min(b.range().0);
    let end = a.range().1.max(b.range().1);
    let forward = lead.cursor >= lead.anchor;
    Caret {
        cursor: if forward { end } else { start },
        anchor: if forward { start } else { end },
        goal_col: lead.goal_col,
        primary: a.primary || b.primary,
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    DocStart,
    DocEnd,
    PageUp(usize),
    PageDown(usize),
}

/// How `EditOp::Case` rewrites the text it is given.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Case {
    Upper,
    Lower,
    Title,
    /// `fooBar`: the words run together, the first one lowercase.
    Camel,
    /// `foo_bar`.
    Snake,
    /// `foo-bar`.
    Kebab,
}

/// What `EditOp::Transform` turns the text it is given into: the encodings and
/// digests a developer needs on a string they are looking at, rather than in a
/// terminal beside the editor. Each is `text -> text`, so the result lands
/// where the text was and Ctrl+Z takes it back; the arithmetic is in
/// `state::codec`, which is where the test vectors are too.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Transform {
    /// `encodeURIComponent` and its inverse: a component is data going *into*
    /// a URL, so `/`, `?` and `&` are escaped.
    UrlEncode,
    UrlDecode,
    Base64Encode,
    /// Takes either alphabet, padded or not — so it is the answer for a
    /// url-safe string as well.
    Base64Decode,
    /// The url-safe alphabet, unpadded: what a JWT or a query parameter wants.
    Base64UrlEncode,
    HexEncode,
    HexDecode,
    HtmlEncode,
    HtmlDecode,
    /// The body of a JSON string without its quotes, and back.
    JsonEscape,
    JsonUnescape,
    Md5,
    Sha1,
    Sha256,
    Sha512,
    Crc32,
}

/// Text as the clipboard of the system has it: ended by `\n` alone but on
/// Windows, whatever the file has, and there without the NUL it would end at.
fn outgoing(text: String, windows: bool) -> String {
    match windows {
        true if text.contains('\0') => text.replace('\0', ""),
        true => text,
        false => super::document::plain(text),
    }
}

/// What a copy took, a part from each caret, which its text alone cannot say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copied {
    pub parts: Vec<String>,
    /// Nothing was selected: each part is a whole line, its end included, and
    /// goes above the line it is pasted on.
    pub lines: bool,
}

impl Copied {
    /// What goes on the clipboard, for any other program to paste.
    pub fn text(&self) -> String {
        outgoing(self.parts.join(if self.lines { "" } else { "\n" }), cfg!(windows))
    }
}

#[derive(Clone, Debug)]
pub enum EditOp {
    Insert(String),
    /// Text arriving from the clipboard. Distinct from `Insert` because it is
    /// the one insertion that may be *split* across the carets: text with one
    /// line per caret goes back the way a multi-caret copy took it.
    Paste(String),
    /// The same text, laid out for where it landed rather than kept as it was
    /// copied — Paste And Indent, which is a command of its own because an
    /// ordinary paste has to put back exactly what was taken (Sublime draws the
    /// same line, and puts them on Ctrl+V and Ctrl+Shift+V).
    ///
    /// What "laid out" means is the language's to say: `preserveIndent` and
    /// `indentOnPaste` in its `.tmPreferences`, read by
    /// [`crate::syntax::SyntaxRules::reindent`]. Never split across the carets
    /// the way `Paste` is: text going back to the carets it came from is text
    /// that already fits them.
    PasteIndented(String),
    Backspace,
    Delete,
    /// To the edge of the word beside the caret, the way the word motions go.
    /// `part` for one part of it: a hump of `camelCase`, what is between underscores.
    DeleteWord { forward: bool, part: bool },
    /// To the very start of the caret's line, indentation and all, or to its
    /// end short of the terminator.
    DeleteToLine { end: bool },
    Newline,
    Indent,
    Outdent,
    ToggleComment,
    /// Wrap the lines a caret touches in the language's block comment markers,
    /// or take them off again — the other half of what a `.tmPreferences` says
    /// a comment is, and the only way to reach it in a language that has a line
    /// comment too. A language with no block comment at all is no edit.
    ToggleBlockComment,
    DeleteSelection,
    /// Recase the selection, or the word under the caret when there is none.
    Case(Case),
    /// Encode, decode or digest the selection — the word under the caret when
    /// there is none, the same reach `Case` has. A decode of text that is not
    /// that encoding is no edit at all, never a mangled buffer.
    Transform(Transform),
    /// Whole-line operations on the lines the selection touches — the caret's
    /// line when there is no selection.
    DuplicateLines,
    DeleteLines,
    MoveLines { down: bool },
    /// Rewrite the indentation of every line: tabs into spaces, or spaces
    /// into tabs. A whole-document edit like `SortLines` — indentation is a
    /// property of the file, so converting it is about the file.
    ConvertIndent { tabs: bool },
    /// Sort the selected lines and drop the repeats. With nothing selected it
    /// is the whole document, which is the only whole-document edit there is:
    /// "sort this file" is a sentence about a file, not about a caret.
    SortLines,
    /// Swap the quotes of every quoted run on the lines the carets touch:
    /// `"a"` becomes `'a'`, and pressing it again brings it back. Line-scoped,
    /// like commenting — the gesture is about the line you are looking at.
    SwapQuotes,
    /// What this editor copied, coming back: to each caret its own part when
    /// there is one for each, and all of it otherwise. `indented` lays it out
    /// for where it lands, as [`EditOp::PasteIndented`] does.
    PasteCopied { copied: Copied, indented: bool },
    /// One string per caret, in caret order — what a replacement is when the
    /// text going in is not the same at every caret.
    ///
    /// `Paste` splits a block across the carets it came from; this is the
    /// other way round: the *caller* has already decided what each caret is to
    /// get, which is what "keep the capitals of what you replaced" needs — the
    /// same replacement worn three different ways at three different matches.
    /// One edit and one undo step, however many matches there were.
    Fill(Vec<String>),
    /// Swap what is either side of each caret. With a selection at every one
    /// of several carets, the selections rotate one caret down instead.
    Transpose(Transpose),
    /// Pull the line after each caret's up onto it, or join every line a
    /// selection touches, leaving a space where the break and indent were.
    JoinLines,
    /// Wrap each selection in an opening and closing tag of this name, or the
    /// caret's line when there is none, with a caret on each name to rename it.
    WrapInTag(String),
    /// Take one side of the merge conflict each caret is in, markers and all.
    Conflict(super::conflict::Keep),
    /// Write the closing tag of the innermost tag still open at each caret.
    /// The `>` writes one as a tag is finished; this is the same answer asked
    /// for later, from wherever the caret has got to.
    CloseTag,
}

/// What `EditOp::Transpose` swaps.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Transpose {
    /// The characters either side of the caret, or the two before it at the
    /// end of a line.
    Chars,
    /// The word at or before the caret with the next word on its line.
    Words,
    /// The line above the caret's lines with them, leaving the caret below.
    Lines,
}

/// What a fold command does to the block it is aimed at.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum FoldOp {
    Fold,
    Unfold,
    /// Whichever of the two the block is not already: what the arrow in the
    /// gutter does, and the chord worth having if there is only one.
    Toggle,
    /// The same for the block and every one inside it.
    ToggleInside,
}

/// Which way to ask for another place the selection appears.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Occurrence {
    /// One more caret at the occurrence after the last one found, wrapping.
    Next,
    /// The same, before it.
    Previous,
    /// Every occurrence in the document, in one press.
    All,
    /// Not the one just found — the one after it. The last caret added moves
    /// on rather than another joining it.
    Skip,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Another program is given lines ended as its system ends them, and all
    /// of a text with a NUL in it.
    #[test]
    fn a_copy_is_for_any_program() {
        assert_eq!(outgoing("one\r\ntwo\rthree\n".into(), false), "one\ntwo\nthree\n");
        assert_eq!(outgoing("a\0b".into(), false), "a\0b");
        assert_eq!(outgoing("a\0b\r\nc".into(), true), "ab\r\nc");
        let copied = Copied { parts: vec!["one\r\n".into(), "two\r\n".into()], lines: true };
        assert!(cfg!(windows) || copied.text() == "one\ntwo\n");
    }

    fn view(carets: &[(usize, usize)]) -> EditorView {
        let mut view = EditorView::new(DocId::default());
        view.set_carets(
            carets
                .iter()
                .map(|&(anchor, cursor)| Caret {
                    anchor,
                    cursor,
                    goal_col: None,
                    primary: false,
                })
                .collect(),
        );
        view
    }

    fn ranges(view: &EditorView) -> Vec<(usize, usize)> {
        view.carets().iter().map(|c| c.range()).collect()
    }

    /// The invariants are what every other file relies on: sorted, disjoint,
    /// never empty, exactly one primary. Anything handed in gets fixed up.
    #[test]
    fn carets_are_sorted_disjoint_and_singly_primary() {
        let sorted = view(&[(40, 50), (0, 5), (20, 25)]);
        assert_eq!(ranges(&sorted), [(0, 5), (20, 25), (40, 50)]);
        assert_eq!(sorted.carets().iter().filter(|c| c.primary).count(), 1);

        // Sharing text fuses them into the span they cover.
        assert_eq!(ranges(&view(&[(0, 10), (5, 20)])), [(0, 20)]);
        // Sharing only a boundary does not: `0..10` and `10..20` are two
        // selections of two different runs of text, which is what abutting
        // matches are. Fusing them made Replace All drop every replacement but
        // the first — see `overlapping`.
        assert_eq!(ranges(&view(&[(0, 10), (10, 20)])), [(0, 10), (10, 20)]);
        // Two bare carets left on the same character are one caret.
        assert_eq!(ranges(&view(&[(7, 7), (7, 7)])), [(7, 7)]);
        // And a bare caret on the edge of a selection is that one place: both
        // type into the same gap, so typing through it twice is the thing this
        // is here to stop.
        assert_eq!(ranges(&view(&[(0, 10), (10, 10)])), [(0, 10)]);
        assert_eq!(ranges(&view(&[(10, 10), (10, 20)])), [(10, 20)]);
        // Nothing at all leaves the view with the caret it had.
        let mut empty = view(&[(3, 3)]);
        empty.set_carets(Vec::new());
        assert_eq!(ranges(&empty), [(3, 3)]);
    }

    /// A merged selection keeps growing the way the caret that led it was
    /// going, or a drag backwards would flip end over end mid-gesture.
    #[test]
    fn merging_keeps_the_leading_direction() {
        let mut view = EditorView::new(DocId::default());
        view.set_carets(vec![
            Caret { anchor: 30, cursor: 10, goal_col: None, primary: true },
            Caret { anchor: 15, cursor: 20, goal_col: None, primary: false },
        ]);
        let caret = view.carets()[0];
        assert_eq!((caret.anchor, caret.cursor), (30, 10));
    }

    /// A modified click on a caret that is already there takes it away — and
    /// never the last one, which would leave nowhere to type.
    #[test]
    fn toggling_adds_then_removes() {
        let mut view = EditorView::new(DocId::default());
        view.set_cursor(5, false);
        view.toggle_caret(20);
        assert_eq!(ranges(&view), [(5, 5), (20, 20)]);
        view.toggle_caret(20);
        assert_eq!(ranges(&view), [(5, 5)]);
        view.toggle_caret(5);
        assert_eq!(ranges(&view), [(5, 5)]);
        assert_eq!(view.carets().iter().filter(|c| c.primary).count(), 1);
    }

    #[test]
    fn collapsing_keeps_the_primary_and_reports_whether_it_did_anything() {
        let mut view = EditorView::new(DocId::default());
        view.set_cursor(5, false);
        view.toggle_caret(20);
        assert!(view.collapse());
        assert_eq!(ranges(&view), [(20, 20)]);
        assert!(!view.collapse());
    }
}
