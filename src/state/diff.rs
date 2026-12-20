//! Line diffs between two texts: a patch to read, and the runs that differ.
//! Called on workers — a diff costs the length of both texts.

use std::ops::Range;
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
    let old: Vec<&str> = base.split_inclusive('\n').collect();
    let new: Vec<&str> = ours.split_inclusive('\n').collect();
    let mut starts = Vec::with_capacity(new.len() + 1);
    let mut at = 0;
    starts.push(at);
    for line in &new {
        at += line.chars().count();
        starts.push(at);
    }
    let deadline = Instant::now() + PATIENCE;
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
}
