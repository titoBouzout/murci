//! Which bracket answers which. Those in strings and comments are read apart
//! from those of the code around them, as far as the colours say which is which.

use ropey::Rope;

/// What a character is part of, as its scopes tell it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Code,
    /// Code written in a string: what is between the braces of a template.
    CodeInString,
    /// A string or a comment.
    Text,
}

/// What is known of the character at an offset. The colours reach a little past
/// the screen, so far from it the answer is `None`, and counts as code.
pub type Places<'a> = &'a dyn Fn(usize) -> Option<Place>;

/// Whether something at `at` belongs with what was started in text, or in code.
pub fn belongs(place: Places<'_>, at: usize, in_text: bool) -> bool {
    (place(at) == Some(Place::Text)) == in_text
}

/// The bracket that answers the one at `here`, looked for forward or back
/// through `budget` characters.
pub fn partner(text: &Rope, here: usize, pair: (char, char), forward: bool, budget: usize, place: Places<'_>) -> Option<usize> {
    let in_text = place(here) == Some(Place::Text);
    find(text, if forward { here + 1 } else { here }, pair, forward, budget, in_text, place)
}

/// The opener of `pair` that a closer written at `at` would answer.
pub fn opener_before(text: &Rope, at: usize, pair: (char, char), budget: usize, place: Places<'_>) -> Option<usize> {
    // Past the quote that ends a string is in the code again, though the quote
    // itself is of the string.
    let in_text = at.checked_sub(1).and_then(place) == Some(Place::Text) && place(at) != Some(Place::Code);
    find(text, at, pair, false, budget, in_text, place)
}

/// The first bracket from `from` on that is not of a pair of its own.
///
/// Depth over this one pair only. A `)` does not close a `[`, and counting
/// every kind at once would make one stray bracket of another kind move the
/// answer.
fn find(text: &Rope, from: usize, (open, close): (char, char), forward: bool, budget: usize, in_text: bool, place: Places<'_>) -> Option<usize> {
    let (enters, leaves) = if forward { (open, close) } else { (close, open) };
    let mut chars = text.chars_at(from);
    let mut depth = 1usize;
    for step in 0..budget {
        let c = if forward { chars.next() } else { chars.prev() }?;
        let at = if forward { from + step } else { from - step - 1 };
        if in_text && !c.is_whitespace() && !matches!(place(at), Some(Place::Text | Place::CodeInString)) {
            // Out of the string: a bracket of another one does not answer.
            return None;
        }
        if (c != enters && c != leaves) || !belongs(place, at, in_text) {
            continue;
        }
        if c == enters {
            depth += 1;
        } else {
            depth -= 1;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

/// The two halves of the pair a caret at `at` is touching, if it is touching
/// one and its partner is close enough to find. `pairs` is each opener followed
/// by its closer.
///
/// "Touching" is either side of the caret, and an opener is preferred to a
/// closer when the caret sits between two of them: `|(` reads as being about
/// to go inside, which is the answer that says more.
///
/// Bounded by `budget` characters in the direction it searches, and by nothing
/// else — never by the length of the document. An unclosed brace at the top of
/// a large file is a search that finds nothing however far it runs, and this is
/// a frame's work, so it has to stop.
pub fn touching(text: &Rope, at: usize, pairs: &str, budget: usize, place: Places<'_>) -> Option<(usize, usize)> {
    let at = at.min(text.len_chars());
    let kind = |at: usize| {
        let c = text.get_char(at)?;
        let mut chars = pairs.chars();
        while let (Some(open), Some(close)) = (chars.next(), chars.next()) {
            if c == open || c == close {
                return Some((at, (open, close), c == open));
            }
        }
        None
    };
    let after = kind(at);
    let before = at.checked_sub(1).and_then(kind);
    // An opener under the caret first, then a closer behind it, then whichever
    // of the two is left: the caret goes *into* a block before it goes out of
    // the one it is leaving.
    let (here, pair, opens) = after.filter(|k| k.2).or(before.filter(|k| !k.2)).or(after).or(before)?;
    let there = partner(text, here, pair, opens, budget, place)?;
    Some((here.min(there), here.max(there)))
}

/// The nearest pair a caret at `at` is inside of, bounded as [`touching`] is.
pub fn around(text: &Rope, at: usize, pairs: &str, budget: usize, place: Places<'_>) -> Option<(usize, usize)> {
    let at = at.min(text.len_chars());
    let mut chars = pairs.chars();
    let mut nearest = None;
    while let (Some(open), Some(close)) = (chars.next(), chars.next()) {
        let here = opener_before(text, at, (open, close), budget, place);
        nearest = nearest.max(here.map(|here| (here, (open, close))));
    }
    let (here, pair) = nearest?;
    partner(text, here, pair, true, budget, place).filter(|there| *there >= at).map(|there| (here, there))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The innermost pair, whichever kind it is, and none from outside of one.
    #[test]
    fn a_caret_inside_finds_the_brackets_around_it() {
        let text = Rope::from_str("f(a, [b, c], d) e");
        let find = |at: usize| around(&text, at, "()[]{}", 1000, &nothing_known);
        assert_eq!(find(4), Some((1, 14)));
        assert_eq!(find(8), Some((5, 10)));
        assert_eq!(find(12), Some((1, 14)));
        assert_eq!((find(0), find(17)), (None, None));
        assert_eq!(around(&Rope::from_str("(open"), 3, "()", 1000, &nothing_known), None);
    }

    /// Between the quote that ends a string and the bracket around it.
    #[test]
    fn a_bracket_after_a_string_is_of_the_code() {
        let text = Rope::from_str("f(\"x\")");
        let place = |at: usize| (at < text.len_chars()).then(|| if (2..5).contains(&at) { Place::Text } else { Place::Code });
        assert_eq!(opener_before(&text, 5, ('(', ')'), 100, &place), Some(1));
        assert_eq!(opener_before(&text, 4, ('(', ')'), 100, &place), None, "in the string still");
    }

    fn nothing_known(_: usize) -> Option<Place> {
        None
    }

    fn found(text: &Rope, at: usize, pairs: &str, budget: usize) -> Option<(usize, usize)> {
        touching(text, at, pairs, budget, &nothing_known)
    }

    /// Either side of the caret counts as touching one, nesting is counted, and
    /// a bracket of another kind in between does not move the answer.
    #[test]
    fn a_caret_touching_a_bracket_finds_its_partner() {
        let text = Rope::from_str("a(b[c]d)e");
        let find = |at: usize| found(&text, at, "()[]{}", 1000);

        // Just before the `(`, which is the opener under the caret.
        assert_eq!(find(1), Some((1, 7)));
        // Just after it: still touching, and still that pair.
        assert_eq!(find(2), Some((1, 7)));
        // The nested pair, from either side.
        assert_eq!(find(3), Some((3, 5)));
        assert_eq!(find(6), Some((3, 5)));
        // Just after the closing `)`, searching backwards.
        assert_eq!(find(8), Some((1, 7)));
        // Nowhere near one.
        assert_eq!(find(0), None);
    }

    /// An opener under the caret beats a closer behind it: `)|(` is a caret
    /// about to go into the second block, not one still leaving the first.
    #[test]
    fn an_opener_ahead_beats_a_closer_behind() {
        assert_eq!(found(&Rope::from_str("(a)(b)"), 3, "()", 1000), Some((3, 5)));
        // Between two closers, the one behind.
        assert_eq!(found(&Rope::from_str("(())"), 3, "()", 1000), Some((1, 2)));
    }

    /// A bracket whose partner is not there — or is further away than the scan
    /// is allowed to read — is not marked. The cost of a frame is the cost of
    /// what is on it, however long the file is.
    #[test]
    fn an_unmatched_bracket_is_not_hunted_across_the_file() {
        let text = Rope::from_str(&format!("({}", "x".repeat(5_000)));
        assert_eq!(found(&text, 0, "()", 1000), None);

        let closed = Rope::from_str(&format!("({})", "x".repeat(5_000)));
        // Past the budget: no answer rather than a long search.
        assert_eq!(found(&closed, 0, "()", 100), None);
        // Within it: found.
        assert_eq!(found(&closed, 0, "()", 10_000), Some((0, 5_001)));
    }

    /// No pairs configured is the feature turned off, not a crash and not a
    /// scan that finds punctuation.
    #[test]
    fn no_pairs_means_no_matching() {
        assert_eq!(found(&Rope::from_str("(a)"), 0, "", 1000), None);
    }

    /// The text of `drawn`, under which `t` marks text, `i` the code in a
    /// string and `?` what no colour has reached.
    fn pair_of(drawn: &str, at: usize) -> Option<(usize, usize)> {
        let (text, under) = drawn.split_once('\n').unwrap();
        let under: Vec<char> = under.chars().collect();
        let place = |at: usize| match under.get(at) {
            Some('t') => Some(Place::Text),
            Some('i') => Some(Place::CodeInString),
            Some('?') => None,
            _ => Some(Place::Code),
        };
        touching(&Rope::from_str(text), at, "()[]{}", 1000, &place)
    }

    #[test]
    fn brackets_in_strings_answer_only_one_another() {
        let call = "f(\")\")\n  ttt ";
        assert_eq!(pair_of(call, 1), Some((1, 5)));
        assert_eq!(pair_of(call, 6), Some((1, 5)));
        // The one in the string answers nothing, in the string or out of it.
        assert_eq!(pair_of(call, 3), None);
        assert_eq!(pair_of("\"(\" + \")\"\nttt   ttt", 1), None);
        // Two in one string do, with code between them or not.
        assert_eq!(pair_of("\"(a)\"\nttttt", 1), Some((1, 3)));
        let template = "`(${f(1)})`\nttiiiiiiitt";
        assert_eq!(pair_of(template, 1), Some((1, 9)));
        assert_eq!(pair_of(template, 5), Some((5, 7)));
        // Where no colour has reached, a bracket is one of code.
        assert_eq!(pair_of("(a)\n ??", 0), Some((0, 2)));
    }
}
