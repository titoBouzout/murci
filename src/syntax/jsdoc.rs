//! What a JSDoc comment says of its types and names, read from the comment
//! itself: TypeScript leaves some of it out of what it says about a name.

use std::ops::Range;

use super::embed::close_of;

/// The part of a tag before its words.
#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub word: String,
    /// The type between its braces, without the comment's margin.
    pub is: Option<String>,
    /// The name as it was written, where that is `[in brackets]`.
    pub bracketed: Option<String>,
}

/// Lines above a name in which its comment is looked for.
pub const LINES_ABOVE: usize = 400;

/// The documentation comment of the name `text` ends right before.
pub fn above(text: &str) -> Option<&str> {
    range_above(text).map(|range| &text[range])
}

/// Where in `text` the tags of that comment are, from the first on.
pub fn tags_above(text: &str) -> Option<Range<usize>> {
    let comment = range_above(text)?;
    let mut at = comment.start;
    for line in text[comment.clone()].split_inclusive('\n') {
        if line.trim_start_matches(|c: char| c.is_whitespace() || c == '*').starts_with('@') {
            return Some(at..comment.end);
        }
        at += line.len();
    }
    None
}

fn range_above(text: &str) -> Option<Range<usize>> {
    let end = text.rfind("*/")?;
    let (before, between) = (&text[..end], &text[end + 2..]);
    // Only what a declaration starts with. A bracket or an operator means the
    // comment is about something the name is only inside of.
    let introduces = |c: char| c.is_whitespace() || c.is_alphanumeric() || "_$.*#'\"".contains(c);
    if !between.chars().all(introduces) {
        return None;
    }
    let start = before.rfind("/**")? + 3;
    (!before[start..].contains("*/")).then_some(start..end)
}

/// The head of every tag in a comment, in order.
pub fn heads(comment: &str) -> Vec<Head> {
    let mut heads = Vec::new();
    let (mut at, mut in_code) = (0, false);
    while at < comment.len() {
        let end = comment[at..].find('\n').map_or(comment.len(), |n| at + n + 1);
        let line = comment[at..end].trim_start();
        let line = line.strip_prefix('*').unwrap_or(line).trim_start();
        in_code ^= line.starts_with("```");
        let word = line.strip_prefix('@').filter(|_| !in_code).map(|tag| {
            let len = tag.find(|c: char| !c.is_alphanumeric()).unwrap_or(tag.len());
            &tag[..len]
        });
        let Some(word) = word.filter(|word| !word.is_empty()) else {
            at = end;
            continue;
        };
        let mut from = end - line.len() + 1 + word.len();
        let mut is = None;
        let rest = comment[from..end].trim_start();
        if word != "example" && rest.starts_with('{') && !rest.starts_with("{@") {
            let open = end - rest.len() + 1;
            if let Ok(close) = close_of(comment, open, 1) {
                is = Some(unmargined(&comment[open..close]));
                from = close + 1;
            }
        }
        let end = comment[from..].find('\n').map_or(comment.len(), |n| from + n + 1);
        heads.push(Head { word: word.to_string(), is, bracketed: bracketed(comment[from..end].trim_start()) });
        at = end;
    }
    heads
}

fn bracketed(text: &str) -> Option<String> {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '[' => depth += 1,
            ']' if depth == 1 => return Some(text[..=at].to_string()),
            ']' => depth = depth.checked_sub(1)?,
            _ if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// A type without the margin of the comment it is in, indented with spaces.
pub fn unmargined(is: &str) -> String {
    let lines = is.lines().enumerate().map(|(n, line)| {
        let bare = match line.trim_start().strip_prefix('*').filter(|_| n > 0) {
            Some(rest) => rest.strip_prefix(' ').unwrap_or(rest),
            None => line,
        };
        let code = bare.trim_start();
        let indent: usize = bare[..bare.len() - code.len()].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
        format!("{}{}", " ".repeat(indent), code.trim_end())
    });
    lines.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_comment_belongs_to_the_name_right_under_it() {
        let doc = "/** other */ let a = 1\n/**\n * @x\n */\n";
        for under in ["", "export const ", "export default async function* ", "static #", "Foo.prototype."] {
            assert_eq!(above(&format!("{doc}{under}")), Some("\n * @x\n "), "{under}");
        }
        // An argument, a value, a plain comment, and nothing.
        for (text, why) in [
            (format!("{doc}function f("), "an argument"),
            (format!("{doc}const a = "), "a value"),
            ("/* plain */ let ".to_string(), "plain"),
            ("/** doc */ /* plain */ let ".to_string(), "plain after one"),
            ("let ".to_string(), "none"),
        ] {
            assert_eq!(above(&text), None, "{why}");
        }
    }

    #[test]
    fn heads_are_read_as_they_were_written() {
        let head = |word: &str, is: Option<&str>, bracketed: Option<&str>| Head {
            word: word.into(),
            is: is.map(String::from),
            bracketed: bracketed.map(String::from),
        };
        let comment = "\n * Says {things}.\n * @template {{ a: A }[]} T\n * @param {T} one - first\n * @param {B} [two=[1, 2]] second\n * @type {{\n * \ta: A,\n * }}\n * @example { a: 1 }\n * ```js\n * @not\n * ```\n * @see {@link x}\n * @returns {R}\n * @open {A\n ";
        assert_eq!(
            heads(comment),
            [
                head("template", Some("{ a: A }[]"), None),
                head("param", Some("T"), None),
                head("param", Some("B"), Some("[two=[1, 2]]")),
                head("type", Some("{\n    a: A,\n}"), None),
                head("example", None, None),
                head("see", None, None),
                head("returns", Some("R"), None),
                head("open", None, None),
            ]
        );
        assert_eq!(heads(" @type {A} "), [head("type", Some("A"), None)]);
    }
}
