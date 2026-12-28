//! Growing a selection to the next unit that holds it: the word, the string,
//! inside the brackets, the brackets, the line, the indented block, the
//! paragraph, the file. Whichever holds it most tightly is the next step.

use super::brackets::{Places, belongs, partner};
use ropey::Rope;

/// How far a scan for a bracket or a paragraph's edge goes, in characters and
/// lines. A press is one scan; past this, the next unit up is the file.
const SCAN_CHARS: usize = 100_000;
const SCAN_LINES: usize = 4096;

const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
const QUOTES: [char; 3] = ['"', '\'', '`'];

/// The next selection out from `from..to`, or `None` when it is the file.
///
/// `more` are units somebody who parsed the text knows of.
pub fn grow(text: &Rope, from: usize, to: usize, separators: &str, tab_width: usize, more: &[(usize, usize)], place: Places<'_>) -> Option<(usize, usize)> {
    let len = text.len_chars();
    let (from, to) = (from.min(len), to.min(len));
    let mut found: Vec<(usize, usize)> = Vec::new();
    found.push(super::word_at(text, from, separators));
    found.extend(quoted(text, from, to));
    found.extend(bracketed(text, from, to, place));
    found.extend(lines(text, from, to));
    found.extend(blocks(text, from, to, tab_width));
    found.extend(paragraph(text, from, to));
    found.push((0, len));
    found
        .into_iter()
        .chain(more.iter().copied())
        .filter(|&(start, end)| start <= from && to <= end && (start, end) != (from, to))
        .min_by_key(|&(start, end)| end - start)
}

/// Inside and around the quotes on this line that hold the selection.
fn quoted(text: &Rope, from: usize, to: usize) -> Vec<(usize, usize)> {
    let line = text.char_to_line(from);
    if text.char_to_line(to) != line {
        return Vec::new();
    }
    let start = text.line_to_char(line);
    let chars: Vec<char> = text.line(line).chars().collect();
    let mut out = Vec::new();
    for quote in QUOTES {
        let marks: Vec<usize> = (0..chars.len())
            .filter(|&i| chars[i] == quote && (i == 0 || chars[i - 1] != '\\'))
            .map(|i| start + i)
            .collect();
        for &[open, close] in marks.as_chunks::<2>().0 {
            if open < from && to <= close {
                out.push((open + 1, close));
                out.push((open, close + 1));
            }
        }
    }
    out
}

/// Whether nothing between two places closes the brackets `at` is in: `to` is
/// in them too, or in others inside them. Too far to tell is no.
pub fn in_same_brackets(text: &Rope, at: usize, to: usize, place: Places<'_>) -> bool {
    let len = text.len_chars();
    let (at, to) = (at.min(len), to.min(len));
    if at.abs_diff(to) > SCAN_CHARS {
        return false;
    }
    // Walking back, what leaves them is the bracket that opened them.
    let back = to < at;
    let mut chars = text.chars_at(at);
    let mut depth = 0usize;
    let in_text = place(at) == Some(super::brackets::Place::Text);
    for step in 0..at.abs_diff(to) {
        let Some(c) = (if back { chars.prev() } else { chars.next() }) else { break };
        let (enters, leaves) = (PAIRS.iter().any(|(open, _)| *open == c), PAIRS.iter().any(|(_, close)| *close == c));
        let (enters, leaves) = if back { (leaves, enters) } else { (enters, leaves) };
        let here = if back { at - step - 1 } else { at + step };
        match (enters, leaves, depth) {
            (false, false, _) => {}
            _ if !belongs(place, here, in_text) => {}
            (true, ..) => depth += 1,
            (_, true, 0) => return false,
            (_, true, _) => depth -= 1,
        }
    }
    true
}

/// Inside and around the nearest brackets of any kind that hold the selection:
/// for one in a string, those of the string before those of the code around it.
fn bracketed(text: &Rope, from: usize, to: usize, place: Places<'_>) -> Vec<(usize, usize)> {
    let in_text = place(from) == Some(super::brackets::Place::Text);
    let within = if in_text { held(text, from, to, place, true) } else { Vec::new() };
    if within.is_empty() { held(text, from, to, place, false) } else { within }
}

fn held(text: &Rope, from: usize, to: usize, place: Places<'_>, in_text: bool) -> Vec<(usize, usize)> {
    let floor = from.saturating_sub(SCAN_CHARS);
    let mut pending: Vec<char> = Vec::new();
    let mut chars = text.chars_at(from);
    let mut at = from;
    while at > floor {
        let Some(c) = chars.prev() else { break };
        at -= 1;
        let Some(&(open, close)) = PAIRS.iter().find(|(open, close)| c == *open || c == *close) else { continue };
        if !belongs(place, at, in_text) {
            continue;
        }
        if c == close {
            pending.push(open);
            continue;
        }
        if pending.last() == Some(&open) {
            pending.pop();
            continue;
        }
        if !pending.is_empty() {
            // Unbalanced in between; the text is not well formed here.
            return Vec::new();
        }
        let Some(end) = partner(text, at, (open, close), true, SCAN_CHARS, place) else { return Vec::new() };
        if end >= to {
            return vec![(at + 1, end), (at, end + 1)];
        }
    }
    Vec::new()
}

/// The last line a selection has text on: one ending at the start of a line
/// ends on the line before.
fn last_line(text: &Rope, from: usize, to: usize) -> usize {
    let line = text.char_to_line(to);
    match to > from && line > 0 && text.line_to_char(line) == to {
        true => line - 1,
        false => line,
    }
}

/// The lines the selection touches, without their last terminator and with it.
fn lines(text: &Rope, from: usize, to: usize) -> Vec<(usize, usize)> {
    let first = text.char_to_line(from);
    let last = last_line(text, from, to);
    let start = text.line_to_char(first);
    let end = super::fold::line_end(text, last);
    let through = match last + 1 < text.len_lines() {
        true => text.line_to_char(last + 1),
        false => text.len_chars(),
    };
    vec![(start, end), (start, through)]
}

/// Every indented block the selection is inside, from its head line down.
fn blocks(text: &Rope, from: usize, to: usize, tab_width: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut line = text.char_to_line(from);
    let last = last_line(text, from, to);
    while let Some(head) = super::fold::enclosing(text, tab_width, line) {
        if let Some(end) = super::fold::extent(text, tab_width, head).filter(|end| *end >= last) {
            out.push((text.line_to_char(head), super::fold::line_end(text, end)));
        }
        line = head;
    }
    out
}

/// The run of lines with something on them that holds the selection.
fn paragraph(text: &Rope, from: usize, to: usize) -> Vec<(usize, usize)> {
    let blank = |line: usize| text.line(line).chars().all(char::is_whitespace);
    let (mut first, mut last) = (text.char_to_line(from), last_line(text, from, to));
    if blank(first) && first == last {
        return Vec::new();
    }
    let floor = first.saturating_sub(SCAN_LINES);
    while first > floor && !blank(first - 1) {
        first -= 1;
    }
    let ceiling = (last + SCAN_LINES).min(text.len_lines() - 1);
    while last < ceiling && !blank(last + 1) {
        last += 1;
    }
    vec![(text.line_to_char(first), super::fold::line_end(text, last))]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bracket in a string closes none of the code's, nor leaves a call.
    #[test]
    fn a_bracket_in_a_string_is_not_one_of_the_code() {
        use crate::state::brackets::Place;
        let rope = Rope::from_str("f(a, \")\", (b)) g(\"(x)\")");
        let place = |at: usize| Some(if (5..8).contains(&at) || (17..22).contains(&at) { Place::Text } else { Place::Code });
        assert_eq!(bracketed(&rope, 2, 3, &place), [(2, 13), (1, 14)]);
        assert!(in_same_brackets(&rope, 2, 9, &place));
        assert!(!in_same_brackets(&rope, 2, 14, &place));
        // In the string its own come first, and then those it is in.
        assert_eq!(bracketed(&rope, 19, 20, &place), [(19, 20), (18, 21)]);
        assert_eq!(bracketed(&rope, 6, 6, &place), [(2, 13), (1, 14)]);
    }

    /// Every step out from a caret, as the text it selects.
    fn steps(text: &str, at: usize) -> Vec<String> {
        let rope = Rope::from_str(text);
        let (mut from, mut to) = (at, at);
        let mut out = Vec::new();
        while let Some((start, end)) = grow(&rope, from, to, " .,()[]{}\"'`;:", 4, &[], &|_| None) {
            out.push(rope.slice(start..end).to_string());
            (from, to) = (start, end);
        }
        out
    }

    #[test]
    fn a_caret_grows_word_string_brackets_line_block_file() {
        let text = "fn a() {\n    call(x, \"two words\");\n    other();\n}\n\nfn b() {}\n";
        let at = text.find("words").unwrap() + 1;
        assert_eq!(
            steps(text, at),
            [
                "words",
                "two words",
                "\"two words\"",
                "x, \"two words\"",
                "(x, \"two words\")",
                "    call(x, \"two words\");",
                "    call(x, \"two words\");\n",
                "\n    call(x, \"two words\");\n    other();\n",
                "{\n    call(x, \"two words\");\n    other();\n}",
                "fn a() {\n    call(x, \"two words\");\n    other();\n}",
                "fn a() {\n    call(x, \"two words\");\n    other();\n}\n",
                text,
            ]
        );
    }

    #[test]
    fn an_unclosed_bracket_is_passed_over_not_trusted() {
        let text = "a (b c\nd\n";
        let at = text.find('c').unwrap();
        assert_eq!(steps(text, at)[..2], ["c", "a (b c"]);
    }
}
