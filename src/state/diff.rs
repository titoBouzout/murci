//! Line diffs between two texts: a patch to read, and the runs that differ.
//! Called on workers — a diff costs the length of both texts.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use similar::{Algorithm, TextDiff};

/// How long a diff may look for the shortest answer before settling for a
/// longer one. It runs off the frame, but somebody pressed a key and waits.
const PATIENCE: Duration = Duration::from_secs(2);

/// `old` against `new` as a unified patch, under the two names given.
pub fn patch(old: &str, new: &str, old_name: &str, new_name: &str) -> String {
    TextDiff::configure()
        .timeout(PATIENCE)
        .diff_lines(old, new)
        .unified_diff()
        .context_radius(3)
        .header(old_name, new_name)
        .to_string()
}

/// A run of `ours` that differs from the base, and what the base has there.
#[derive(Clone, Debug, PartialEq)]
pub struct Hunk {
    /// Characters of `ours`; empty where the base has lines `ours` dropped.
    pub chars: Range<usize>,
    pub base: String,
}

/// Every run of `ours` that is not as the base has it, in order. Lines end at
/// `\n` on both sides, so the offsets are the rope's characters exactly.
pub fn hunks(base: &str, ours: &str) -> Vec<Hunk> {
    hunks_within(base, ours, PATIENCE)
}

fn hunks_within(base: &str, ours: &str, patience: Duration) -> Vec<Hunk> {
    let old: Vec<&str> = base.split_inclusive('\n').collect();
    let new: Vec<&str> = ours.split_inclusive('\n').collect();
    let mut starts = Vec::with_capacity(new.len() + 1);
    let mut at = 0;
    starts.push(at);
    for line in &new {
        at += line.chars().count();
        starts.push(at);
    }
    let deadline = Instant::now() + patience;
    let ops = similar::capture_diff_slices_deadline(Algorithm::Myers, &old, &new, Some(deadline));
    similar::group_diff_ops(ops, 0)
        .into_iter()
        .filter_map(|group| {
            let (first, last) = (group.first()?, group.last()?);
            let was = first.old_range().start..last.old_range().end;
            let now = first.new_range().start..last.new_range().end;
            Some(Hunk { chars: starts[now.start]..starts[now.end], base: old[was].concat() })
        })
        .collect()
}

/// The hunks a selection touches: overlapping it, or a removal sitting at
/// either end of it.
pub fn touching(hunks: &[Hunk], from: usize, to: usize) -> impl Iterator<Item = &Hunk> {
    hunks.iter().filter(move |hunk| {
        let Range { start, end } = hunk.chars;
        match start == end {
            true => (from..=to).contains(&start),
            // A bare caret counts as the character it is in front of.
            false => start < to.max(from + 1) && from < end,
        }
    })
}

/// How the lines of a [`Changed`] differ from the base.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Modified,
    /// The base has lines here that are gone.
    Deleted,
}

/// Lines that are not as git has them; none where some were taken away.
#[derive(Clone, Debug, PartialEq)]
pub struct Changed {
    pub lines: Range<usize>,
    pub kind: Kind,
}

/// The same patience for what is asked at every pause in the typing.
const GLANCE: Duration = Duration::from_millis(200);

/// Every run of lines of `ours` that is not as the base has it, in order.
pub fn changed(base: &str, ours: &ropey::Rope) -> Vec<Changed> {
    let is_open = |at: usize| at > ours.line_to_char(ours.char_to_line(at));
    hunks_within(base, &ours.to_string(), GLANCE)
        .into_iter()
        .map(|hunk| {
            let first = ours.char_to_line(hunk.chars.start);
            let kind = match (hunk.chars.is_empty(), hunk.base.is_empty()) {
                (true, _) => Kind::Deleted,
                (false, true) => Kind::Added,
                (false, false) => Kind::Modified,
            };
            // The last line of a text may end without a break.
            let end = match kind {
                Kind::Deleted => first,
                _ => ours.char_to_line(hunk.chars.end) + usize::from(is_open(hunk.chars.end)),
            };
            Changed { lines: first..end, kind }
        })
        .collect()
}

/// `ours` with every hunk as the base has it, but those `kept` says.
pub fn with_only(ours: &str, hunks: &[Hunk], kept: impl Fn(&Hunk) -> bool) -> String {
    let mut out = String::with_capacity(ours.len());
    let mut chars = ours.chars();
    let mut at = 0;
    for hunk in hunks.iter().filter(|hunk| !kept(hunk)) {
        out.extend(chars.by_ref().take(hunk.chars.start - at));
        out.push_str(&hunk.base);
        chars.by_ref().take(hunk.chars.len()).for_each(drop);
        at = hunk.chars.end;
    }
    out.extend(chars);
    out
}

/// How a document differs from what git has of its file.
#[derive(Default)]
pub struct AgainstGit {
    /// What git has, and of which file: `None` where it has none.
    base: Option<Arc<str>>,
    of: Option<PathBuf>,
    /// Git may have something else by now.
    is_known: bool,
    is_asked: bool,
    /// The version of the text `changed` was read from.
    version: u64,
    /// Sorted and disjoint, and moved with the text until the next answer.
    changed: Vec<Changed>,
}

/// What a worker is to compare a document with.
pub enum Base {
    Known(Arc<str>),
    /// Ask git first.
    Ask,
}

impl AgainstGit {
    /// What is to be asked now of the text at `version`, which counts as asked.
    pub fn ask(&mut self, path: &std::path::Path, version: u64) -> Option<Base> {
        if self.is_asked {
            return None;
        }
        let asked = match &self.base {
            _ if !self.is_known || self.of.as_deref() != Some(path) => Base::Ask,
            Some(base) if self.version != version => Base::Known(base.clone()),
            _ => return None,
        };
        (self.is_asked, self.is_known) = (true, true);
        self.of = Some(path.to_path_buf());
        Some(asked)
    }

    /// An answer about the text at `version`, which is at `now` by now.
    pub fn accept(&mut self, base: Option<Arc<str>>, (version, now): (u64, u64), changed: Vec<Changed>) {
        self.is_asked = false;
        if base.is_none() {
            self.changed.clear();
        }
        self.base = base;
        if version == now {
            (self.version, self.changed) = (version, changed);
        }
    }

    /// Git may have something else than it had.
    pub fn doubt(&mut self) {
        self.is_known = false;
    }

    /// Carry the lines along with an edit from `line` that took `was` line
    /// breaks away and put `now` in.
    pub fn shift(&mut self, line: usize, was: usize, now: usize) {
        if was == now {
            return;
        }
        let map = |at: usize| match at {
            at if at <= line => at,
            at if at > line + was => at - was + now,
            at => at.min(line + now),
        };
        for changed in &mut self.changed {
            changed.lines = map(changed.lines.start)..map(changed.lines.end);
        }
        // One whose lines all went is the next answer's to say.
        self.changed.retain(|changed| changed.kind == Kind::Deleted || !changed.lines.is_empty());
    }

    /// Those with any of `lines`, or that took some away right before one.
    pub fn within(&self, lines: Range<usize>) -> &[Changed] {
        let is_before = |c: &Changed| c.lines.end < lines.start || c.lines.end == lines.start && !c.lines.is_empty();
        let first = self.changed.partition_point(is_before);
        let count = self.changed[first..].partition_point(|c| c.lines.start < lines.end);
        &self.changed[first..first + count]
    }

    /// What `lines` are marked as, where they are.
    pub fn kind_of(&self, lines: Range<usize>) -> Option<Kind> {
        let found = self.within(lines);
        let first = found.first()?.kind;
        Some(if found.iter().all(|c| c.kind == first) { first } else { Kind::Modified })
    }

    pub fn is_same(&self) -> bool {
        self.changed.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hunk_is_where_the_text_moved_away_from_the_base() {
        let base = "a\nb\nc\nd\n";
        let ours = "a\nB\nc\nd\ne\n";
        let found = hunks(base, ours);
        assert_eq!(
            found,
            vec![
                Hunk { chars: 2..4, base: "b\n".into() },
                Hunk { chars: 8..10, base: String::new() },
            ]
        );
        // A line taken out is an empty run, with what was there.
        let gone = hunks(base, "a\nd\n");
        assert_eq!(gone, vec![Hunk { chars: 2..2, base: "b\nc\n".into() }]);
    }

    #[test]
    fn a_caret_touches_the_hunk_it_is_in_and_no_other() {
        let found = hunks("a\nb\nc\nd\n", "a\nB\nc\nD\n");
        let at = |from, to| touching(&found, from, to).map(|h| h.chars.start).collect::<Vec<_>>();
        assert_eq!(at(3, 3), [2]);
        assert_eq!(at(2, 2), [2]);
        assert_eq!(at(4, 4), Vec::<usize>::new(), "the line after is not changed");
        assert_eq!(at(0, 8), [2, 6]);
        assert_eq!(at(0, 2), Vec::<usize>::new(), "a selection ending where a hunk starts");
        let gone = hunks("a\nb\nc\n", "a\nc\n");
        assert_eq!(touching(&gone, 2, 2).count(), 1);
        assert_eq!(touching(&gone, 0, 0).count(), 0);
    }

    #[test]
    fn a_patch_names_both_sides() {
        let text = patch("a\n", "b\n", "disk", "buffer");
        assert!(text.starts_with("--- disk\n+++ buffer\n"), "{text}");
        assert!(text.contains("-a\n+b\n"));
    }

    fn runs(base: &str, ours: &str) -> Vec<(Range<usize>, Kind)> {
        changed(base, &ropey::Rope::from_str(ours)).into_iter().map(|c| (c.lines, c.kind)).collect()
    }

    #[test]
    fn the_lines_that_changed_and_how() {
        assert_eq!(runs("a\nb\nc\n", "a\nX\nc\nd\n"), [(1..2, Kind::Modified), (3..4, Kind::Added)]);
        assert_eq!(runs("a\nb\nc\n", "a\nc\n"), [(1..1, Kind::Deleted)]);
        assert_eq!(runs("a\nb\n", "a\n"), [(1..1, Kind::Deleted)], "at the very end");
        assert_eq!(runs("a\nb\n", "a\nb"), [(1..2, Kind::Modified)], "a last line without its break");
        assert_eq!(runs("", "a\nb\n"), [(0..2, Kind::Added)]);
        assert_eq!(runs("a\n", ""), [(0..0, Kind::Deleted)]);
        assert_eq!(runs("a\r\né\r\n", "a\r\nee\r\n"), [(1..2, Kind::Modified)]);
        assert_eq!(runs("a\n", "a\n"), []);
    }

    #[test]
    fn only_what_is_kept_is_ours() {
        let (base, ours) = ("a\nb\nc\nd\né\n", "a\nB\nc\nnew\nd\n");
        let all = hunks(base, ours);
        assert_eq!(all.len(), 3);
        assert_eq!(with_only(ours, &all, |_| false), base);
        assert_eq!(with_only(ours, &all, |_| true), ours);
        assert_eq!(with_only(ours, &all, |hunk| *hunk == all[1]), "a\nb\nc\nnew\nd\né\n");
    }

    /// Asked once for each text, and git again only once it is in doubt; what is
    /// marked moves with the text meanwhile.
    #[test]
    fn an_answer_is_asked_once_and_moves_with_the_text() {
        let path = std::path::Path::new("/a");
        let mut git = AgainstGit::default();
        assert!(matches!(git.ask(path, 1), Some(Base::Ask)));
        assert!(git.ask(path, 1).is_none(), "one at a time");
        let said = |lines: Range<usize>, kind| Changed { lines, kind };
        let marks = vec![said(2..4, Kind::Added), said(6..6, Kind::Deleted)];
        git.accept(Some("base".into()), (1, 1), marks);
        assert!(git.ask(path, 1).is_none());
        assert_eq!(git.kind_of(2..3), Some(Kind::Added));
        assert_eq!((git.kind_of(4..6), git.kind_of(6..7)), (None, Some(Kind::Deleted)));
        assert_eq!(git.kind_of(0..9), Some(Kind::Modified));

        git.shift(0, 0, 2);
        assert_eq!((git.kind_of(2..4), git.kind_of(4..6), git.kind_of(8..9)), (None, Some(Kind::Added), Some(Kind::Deleted)));
        assert!(matches!(git.ask(path, 2), Some(Base::Known(_))));
        // Typed in meanwhile: what it says is of a text that is gone.
        git.accept(Some("base".into()), (2, 3), Vec::new());
        assert!(git.kind_of(4..6).is_some());
        assert!(matches!(git.ask(path, 3), Some(Base::Known(_))));
        git.accept(None, (3, 3), Vec::new());
        assert!(git.is_same() && git.ask(path, 4).is_none(), "git has none of it");
        git.doubt();
        assert!(matches!(git.ask(path, 4), Some(Base::Ask)));
        git.accept(Some("base".into()), (4, 4), Vec::new());
        assert!(matches!(git.ask(std::path::Path::new("/b"), 4), Some(Base::Ask)), "another file by now");
    }
}
