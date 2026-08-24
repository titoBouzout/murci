//! What is being looked for, and how a match is decided.
//!
//! One place, because there are four things asking: the row under the tab bar,
//! the chord that steps to the next occurrence without opening anything, the
//! gesture that puts a caret on every occurrence, and the worker that finds
//! every match in the file so the minimap can mark them. If any two of them
//! decided "is this a match" separately they would disagree — about a capital,
//! about what a word ends at — and the marks in the rail would be about a
//! different question from the one the caret is answering.
//!
//! Matching is by character and not by byte: a rope is characters, the offsets
//! everything here holds are characters, and a needle typed in one alphabet
//! must not match half a glyph in another.
//!
//! Cost is one pass over the span asked about, holding a window the width of
//! the needle — nothing is built for the whole document, and `limit` is what a
//! caller uses to say it only wants the next one, which is the difference
//! between a chord costing the distance to the hit and costing the file.

use ropey::Rope;

/// A query, folded and asked once about how it matches.
///
/// Built where the question is asked and thrown away with it: it holds the
/// needle's characters and nothing about the text it will be looked for in.
#[derive(Clone, Debug)]
pub struct Needle {
    /// The characters to match, lowercased when capitals do not have to
    /// agree — so the fold is paid once here rather than per character of the
    /// document.
    chars: Vec<char>,
    /// Whether the capitals in the query have to be the capitals in the text.
    case: bool,
    /// Whether a match has to have a non-word character on both sides of it.
    whole_word: bool,
    /// What counts as a break between words, from `word_separators`. Owned,
    /// because a needle outlives the frame it was built in when a worker is
    /// the one asking.
    separators: String,
}

impl Needle {
    pub fn new(query: &str, case: bool, whole_word: bool, separators: &str) -> Needle {
        Needle {
            chars: match case {
                true => query.chars().collect(),
                // `flat_map`, not `map`: lowercasing is not one character to
                // one character everywhere — the German sharp s is two — and a
                // needle folded to fewer characters than it matches would slice
                // the text at the wrong place.
                false => query.chars().flat_map(char::to_lowercase).collect(),
            },
            case,
            whole_word,
            separators: separators.to_string(),
        }
    }

    /// The needle taken from a stretch of the text itself — what "find what is
    /// under the cursor" is looking for.
    pub fn of(text: &Rope, start: usize, end: usize, case: bool, whole_word: bool, separators: &str) -> Needle {
        let query: String = text.slice(start.min(end)..end.max(start)).chars().collect();
        Needle::new(&query, case, whole_word, separators)
    }

    /// Characters one match is wide.
    ///
    /// The needle's own length, which is the match's length only because
    /// nothing here is a pattern: a match is the query, so the two are the
    /// same number. It is folded, so this is the folded length — which is why
    /// the fold above must not change how many characters there are.
    pub fn width(&self) -> usize {
        self.chars.len()
    }

    /// Whether `start..end` in `text` has a break on both sides of it, which is
    /// what "whole word" means without a pattern language to say `\b` in.
    pub fn bounded(&self, text: &Rope, start: usize, end: usize) -> bool {
        let before = text.chars_at(start).prev();
        let after = text.chars_at(end).next();
        !before.is_some_and(|c| self.is_word_char(c)) && !after.is_some_and(|c| self.is_word_char(c))
    }

    /// What counts as being *inside* a word, which is
    /// [`super::is_word_char`]'s answer with this needle's separators.
    fn is_word_char(&self, c: char) -> bool {
        super::is_word_char(c, &self.separators)
    }

    /// Where this occurs inside `start..end`, in document order, at most
    /// `limit` of them. See [`Needle::scan`] for the walk and for what counts
    /// as a match; `limit` is the whole difference between the cost of a chord
    /// and the cost of a file.
    pub fn find_in(&self, text: &Rope, start: usize, end: usize, limit: usize) -> Vec<usize> {
        let mut found = Vec::new();
        if limit == 0 {
            return found;
        }
        self.scan(text, start, end, |at| {
            found.push(at);
            found.len() < limit
        });
        found
    }

    /// The last occurrence wholly inside `start..end`, without building the
    /// list of the ones before it.
    ///
    /// Backwards is forwards keeping the last answer, and *only* the last:
    /// a `Vec` of every match above the caret is one `usize` per match,
    /// bounded by the file rather than by anything on screen — which is the
    /// cost `find::MAX` exists to cap on the worker, and there is no reason
    /// for the UI thread to pay a version of it uncapped to answer a question
    /// with one number in it.
    pub fn last_in(&self, text: &Rope, start: usize, end: usize) -> Option<usize> {
        let mut last = None;
        self.scan(text, start, end, |at| {
            last = Some(at);
            true
        });
        last
    }

    /// The one walk, with every match handed to `take` in document order.
    /// `take` says whether to keep going, which is what gives a chord the
    /// right to stop at the first hit and cost the distance to it.
    ///
    /// One pass over `start..end`, holding a window the needle's width — the
    /// rope is walked once and nothing the size of the span is built.
    ///
    /// **Matches do not overlap**, which is what every find in every editor
    /// means by a match and what the rest of this program needs to be true:
    /// each one becomes a caret, and carets that *share text* are merged —
    /// they have to be, since typing through the same character twice is
    /// never what was meant. So overlapping hits become one fat selection
    /// with a replacement each and all but the first thrown away, silently,
    /// while the count reports the length of the list. `aa` occurs twice in
    /// `aaaa` and not three times.
    ///
    /// (Carets that share only a *boundary* are a separate question and are
    /// left alone (`overlapping`, in `state/tab.rs`), which is what lets the two
    /// matches in `aaaa` stay two.)
    fn scan(&self, text: &Rope, start: usize, end: usize, mut take: impl FnMut(usize) -> bool) {
        let width = self.chars.len();
        let end = end.min(text.len_chars());
        if width == 0 || end.saturating_sub(start) < width {
            return;
        }
        let mut window: std::collections::VecDeque<char> = std::collections::VecDeque::with_capacity(width);
        let mut chars = text.chars_at(start);
        let mut at = start;
        while at < end {
            let Some(c) = chars.next() else { break };
            // Folded the same way the needle was, one character at a time. A
            // character whose lowering is longer than itself cannot match a
            // folded needle position-for-position, so it is left as it is and
            // simply fails to match — which is the truthful answer.
            let c = match self.case {
                true => c,
                false => c.to_lowercase().next().unwrap_or(c),
            };
            window.push_back(c);
            if window.len() > width {
                window.pop_front();
            }
            at += 1;
            if window.len() == width && window.iter().copied().eq(self.chars.iter().copied()) {
                let from = at - width;
                if !self.whole_word || self.bounded(text, from, at) {
                    if !take(from) {
                        return;
                    }
                    // Past it, not one character into it: emptying the window
                    // means the next `width` characters have to be read before
                    // anything can match again, which is "advance by the match"
                    // said in the one pass this walk gets. Only on a hit that
                    // was *taken* — a window that matched but failed the
                    // whole-word test is not a match, and a real one may still
                    // start inside it.
                    window.clear();
                }
            }
        }
    }

    /// The first occurrence at or after `from`, wrapping past the end of the
    /// file back to the beginning — the search a "next occurrence" chord does.
    ///
    /// Aligned to `from`, not to the start of the file, because that is what
    /// makes a chord cost the distance to the hit rather than the length of
    /// everything above it. For every needle that cannot overlap itself — which
    /// is every word anybody searches for — the two are the same set. For one
    /// that can, a caret parked *inside* a match can step to a place the mark
    /// list does not have (`aa` in `aaaa` from offset 1 goes to 1, while the
    /// list says 0 and 2). It corrects itself on that one step: from a match's
    /// own start or end the walk lines up with the walk from zero again.
    pub fn next(&self, text: &Rope, from: usize) -> Option<usize> {
        let len = text.len_chars();
        self.find_in(text, from, len, 1).first().copied().or_else(|| {
            self.find_in(text, 0, (from + self.chars.len()).min(len), 1).first().copied()
        })
    }

    /// The last occurrence that *ends* at or before `from`, wrapping past the
    /// beginning of the file back to the end.
    ///
    /// Backwards is forwards over the part before the caret, keeping the last
    /// answer: there is no reading a rope from the right, and an index of every
    /// match would be a thing to keep up to date on every keystroke for a
    /// question that is asked once. So a step back costs the text above the
    /// caret, which is the same walk the colourer does to know what line you
    /// are on — but only the walk: `last_in` holds one offset, not one per
    /// match it went past.
    pub fn previous(&self, text: &Rope, from: usize) -> Option<usize> {
        let len = text.len_chars();
        self.last_in(text, 0, from.min(len))
            .or_else(|| self.last_in(text, 0, len))
    }
}

/// The replacement, wearing the capitals of the text it is replacing.
///
/// What "preserve case" means, and it is deliberately three rules and no more:
/// a match written in lower case, in capitals, or with a capital at the front
/// is a word somebody wrote that way on purpose, and anything else — `iOS`,
/// `XMLHttp`, `foo_Bar` — is a shape this cannot guess at and must not
/// invent, so the replacement goes in exactly as it was typed.
///
/// The letters are what is read: a match of `_` or `42` has no case to keep,
/// and asking about it would make every non-word replacement lower case.
pub fn preserving(was: &str, replacement: &str) -> String {
    let mut letters = was.chars().filter(|c| c.is_alphabetic()).peekable();
    let first_upper = letters.peek().is_some_and(|c| c.is_uppercase());
    let mut any = false;
    let mut all_upper = true;
    let mut rest_lower = true;
    for (index, c) in was.chars().filter(|c| c.is_alphabetic()).enumerate() {
        any = true;
        all_upper &= c.is_uppercase();
        if index > 0 {
            rest_lower &= c.is_lowercase();
        }
    }
    if !any {
        return replacement.to_string();
    }
    if all_upper {
        return replacement.to_uppercase();
    }
    if !first_upper && rest_lower {
        return replacement.to_lowercase();
    }
    if first_upper && rest_lower {
        // A capital at the front and nothing else: put one at the front of the
        // replacement and leave the rest of it as it was typed, so `Foo` →
        // `Bar` and `Foo` → `BarBaz` keeps the hump in the middle.
        let mut out = String::with_capacity(replacement.len());
        let mut chars = replacement.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
        }
        out.push_str(chars.as_str());
        return out;
    }
    replacement.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two answers a needle is built with, and what each of them changes:
    /// capitals, and whether a match has to be a word.
    #[test]
    fn what_counts_as_a_match() {
        let text = Rope::from_str("Foo food foo\nFOO\n");
        let sep = " \t\n";

        let any = Needle::new("foo", false, false, sep);
        assert_eq!(any.find_in(&text, 0, text.len_chars(), usize::MAX), [0, 4, 9, 13]);
        assert_eq!(any.width(), 3);

        // Capitals as written: `Foo` and `FOO` are gone, and the `foo` inside
        // `food` is not — that is the other question.
        let exact = Needle::new("foo", true, false, sep);
        assert_eq!(exact.find_in(&text, 0, text.len_chars(), usize::MAX), [4, 9]);

        // Whole words: `food` is not one of them, whatever the capitals say.
        let word = Needle::new("foo", false, true, sep);
        assert_eq!(word.find_in(&text, 0, text.len_chars(), usize::MAX), [0, 9, 13]);

        // `limit` is what makes a chord cost the distance to the next hit
        // rather than the length of the file.
        assert_eq!(any.find_in(&text, 0, text.len_chars(), 1), [0]);
    }

    /// A match is not looked for inside the one before it.
    ///
    /// The rest of the program depends on this: every match becomes a caret,
    /// and carets that touch are merged, so overlapping hits arrive at
    /// `set_carets` as one fat selection with a replacement each and all but
    /// the first dropped on the floor — `aaaa` replaced `aa` -> `b` came out
    /// `b` and said "replaced 3 matches".
    #[test]
    fn matches_do_not_overlap() {
        let sep = " \n";
        let text = Rope::from_str("aaaa");
        let needle = Needle::new("aa", false, false, sep);
        assert_eq!(needle.find_in(&text, 0, 4, usize::MAX), [0, 2]);

        // An odd number over: the tail that cannot hold another one is not one.
        let text = Rope::from_str("aaaaa");
        assert_eq!(needle.find_in(&text, 0, 5, usize::MAX), [0, 2]);

        // Four spaces are two pairs, which is what collapsing runs of them by
        // hand actually asks for.
        let text = Rope::from_str("a    b");
        assert_eq!(Needle::new("  ", false, false, sep).find_in(&text, 0, 6, usize::MAX), [1, 3]);

        // Stepping from a place that is itself a match agrees with the list,
        // which is every step after the first one: a step lands on a match's
        // start or end, and from there the next walk lines up with the walk
        // from zero.
        let text = Rope::from_str("aaaa");
        assert_eq!(needle.next(&text, 0), Some(0));
        assert_eq!(needle.next(&text, 2), Some(2));
        assert_eq!(needle.previous(&text, 4), Some(2));
        assert_eq!(needle.previous(&text, 2), Some(0));

        // And from inside one it does not, which is the edge `next` documents:
        // a forward step is aligned to where the caret is, and the list is
        // aligned to the start of the file. Only a needle that overlaps itself
        // can tell the difference, and only until the first step.
        assert_eq!(needle.next(&text, 1), Some(1));

        // A window that matches but is not a whole word is not a match, so
        // the one that really is may still start inside it.
        let text = Rope::from_str("aaa aa");
        let word = Needle::new("aa", false, true, sep);
        assert_eq!(word.find_in(&text, 0, 6, usize::MAX), [4]);
    }

    /// Next and previous both wrap, and one undoes the other — which is what
    /// makes stepping through a file with two chords land back where it began.
    #[test]
    fn stepping_wraps_in_both_directions() {
        let text = Rope::from_str("foo bar foo\n");
        let needle = Needle::new("foo", false, false, " \n");

        assert_eq!(needle.next(&text, 0), Some(0));
        assert_eq!(needle.next(&text, 1), Some(8));
        assert_eq!(needle.next(&text, 9), Some(0), "past the last one is the first");
        assert_eq!(needle.previous(&text, 8), Some(0));
        assert_eq!(needle.previous(&text, 0), Some(8), "before the first is the last");
    }

    /// What "preserve case" answers, and what it refuses to guess at.
    #[test]
    fn a_replacement_wears_the_capitals_of_what_it_replaced() {
        assert_eq!(preserving("foo", "bar"), "bar");
        assert_eq!(preserving("FOO", "bar"), "BAR");
        assert_eq!(preserving("Foo", "bar"), "Bar");
        assert_eq!(preserving("Foo", "barBaz"), "BarBaz", "only the front is decided");
        // A shape it cannot name is a shape it does not invent: `fOo` and
        // `iOS` are somebody's spelling, and the replacement goes in as typed.
        assert_eq!(preserving("fOo", "bar"), "bar");
        // Nothing with a letter in it has no case to keep.
        assert_eq!(preserving("42", "bar"), "bar");
    }
}
