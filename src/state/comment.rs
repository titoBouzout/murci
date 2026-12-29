//! What the line after one of a comment begins with.
//!
//! Read out of the line, as [`super::list`] is and for the same reason; what
//! comments are written with is the language's to say ([`Comments`]).

use super::brackets::Place;
use super::document::Document;
use super::list::Marker;
use crate::syntax::Comments;

/// The marker a line that is all comment begins with, `line` being the text up
/// to the caret. The line after it is given the same: `//`, `///`, `#:`.
pub fn line_marker(line: &str, comments: &Comments) -> Option<Marker> {
    let content = line.trim_start_matches([' ', '\t']);
    let indent = &line[..line.len() - content.len()];
    let length: usize = content.chars().take(comments.marker_on(content)?).map(char::len_utf8).sum();
    let (marker, rest) = content.split_at(length);
    // The C of a Fortran is a marker only by itself.
    if marker.is_empty() || marker.ends_with(char::is_alphanumeric) && rest.starts_with(|c: char| !c.is_whitespace()) {
        return None;
    }
    if comments.line_at_margin && !indent.is_empty() {
        return None;
    }
    let signs = &rest[..rest.find(|c: char| c.is_alphanumeric() || c.is_whitespace()).unwrap_or(rest.len())];
    let after = &rest[signs.len()..];
    let signs = match after.chars().next() {
        // `/////////`, which is a rule and not a line of text.
        None if signs.chars().count() > 1 => return None,
        None => signs,
        Some(c) if c.is_whitespace() => signs,
        // A program's first line, and an attribute where comments start alike.
        _ if marker == "#" && signs.starts_with(['!', '[']) => return None,
        _ => "",
    };
    let after = &rest[signs.len()..];
    let blanks = &after[..after.len() - after.trim_start_matches([' ', '\t']).len()];
    let text = &content[..marker.len() + signs.len() + blanks.len()];
    Some(Marker { indent: indent.to_string(), text: text.to_string(), next: text.to_string(), empty: after.trim().is_empty() })
}

/// How many characters of what is on `line` are the mark of a comment that goes
/// on from `above`, where joining the two leaves it in the middle of the text.
pub fn mark_to_join(doc: &Document, above: usize, line: usize) -> usize {
    let text_of = |line: usize| {
        let (start, end) = doc.line_range(line);
        (start, doc.text.slice(start..end).to_string())
    };
    let ((above_at, before), (at, text)) = (text_of(above), text_of(line));
    let comments = doc.comments_on(line);
    let content = text.trim_start_matches([' ', '\t']);
    let indent = text.len() - content.len();
    if let Some(marker) = line_marker(&text, &comments) {
        let goes_on = match line_marker(&before, &comments) {
            Some(marker) => !doc.is_in_string(above_at + marker.indent.len()),
            None => ends_in_line_comment(doc, above_at, &before, &comments),
        };
        return if goes_on && !doc.is_in_string(at + indent) { marker.text.chars().count() } else { 0 };
    }
    let closes = comments.pair().is_some_and(|(_, close)| content.starts_with(close));
    if closes || !content.starts_with('*') || star(doc, above, &before, &comments).is_none() {
        return 0;
    }
    let after = content.trim_start_matches('*');
    match after.is_empty() || after.starts_with([' ', '\t']) {
        true => content.chars().count() - after.trim_start_matches([' ', '\t']).chars().count(),
        false => 0,
    }
}

/// Whether the code on a line has a comment after it, as the colours have it: a
/// `//` in a string is not one, nor is one in `/* */`.
fn ends_in_line_comment(doc: &Document, start: usize, text: &str, comments: &Comments) -> bool {
    let is_comment = |at: usize| doc.place_of(at) == Some(Place::Text) && !doc.is_in_string(at);
    comments.line.iter().map(|marker| marker.trim_end()).filter(|marker| !marker.is_empty()).any(|marker| {
        text.match_indices(marker).any(|(byte, _)| {
            let at = start + text[..byte].chars().count();
            is_comment(at) && at > start && !is_comment(at - 1)
        })
    })
}

/// How far up the opening of a comment is looked for, in lines.
const REACH: usize = 2000;

/// What the line after `before` begins with, its indentation included, in a
/// comment whose every line starts with a star: its opening `/**`, or a line of
/// it. The stars and the blanks are the ones written here.
pub fn star(doc: &Document, line: usize, before: &str, comments: &Comments) -> Option<String> {
    let (open, close) = comments.pair().filter(|(open, _)| open.ends_with('*'))?;
    let content = before.trim_start_matches([' ', '\t']);
    let indent = &before[..before.len() - content.len()];
    if content.contains(close) {
        return None;
    }
    if let Some(rest) = content.strip_prefix(open) {
        return rest.starts_with('*').then(|| format!("{indent} * "));
    }
    let after = content.trim_start_matches('*');
    let stars = &content[..content.len() - after.len()];
    if stars.is_empty() || !after.is_empty() && !after.starts_with(char::is_whitespace) || !is_opened_above(doc, line, open, close) {
        return None;
    }
    let blanks = &after[..after.len() - after.trim_start_matches([' ', '\t']).len()];
    Some(format!("{indent}{stars}{}", if blanks.is_empty() { " " } else { blanks }))
}

/// Whether the lines above, a star at the start of each, go up to one that
/// opens the comment and has not closed it.
fn is_opened_above(doc: &Document, line: usize, open: &str, close: &str) -> bool {
    for above in (line.saturating_sub(REACH)..line).rev() {
        let (start, end) = doc.line_range(above);
        let text: String = doc.text.slice(start..end).chars().skip_while(|c| c.is_whitespace()).collect();
        if text.contains(close) {
            return false;
        }
        if text.starts_with(open) {
            return true;
        }
        if !text.starts_with('*') {
            return false;
        }
    }
    false
}

/// How wide the dashes in front of a mapping are, in a YAML list: the next key
/// of `- a: 1` goes under its `a`. Nothing for an item that is no mapping.
pub fn yaml_item(before: &str) -> Option<usize> {
    let content = before.trim_start_matches(' ');
    let mut rest = content;
    while let Some(after) = rest.strip_prefix('-').filter(|after| after.starts_with(' ')) {
        rest = after.trim_start_matches(' ');
    }
    let width = content.len() - rest.len();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
    let after_key = match quote {
        Some(quote) => rest[1..].split_once(quote).map(|(_, after)| after).filter(|after| after.trim_start().starts_with(':'))?.trim_start(),
        None if rest.starts_with(['#', '{', '[', '|', '>', '?']) => return None,
        None => {
            let said = rest.split(" #").next().unwrap_or(rest).trim_end();
            let is_end = |at: usize| said[at + 1..].chars().next().is_none_or(char::is_whitespace);
            &said[said.match_indices(':').map(|(at, _)| at).find(|at| is_end(*at))?..]
        }
    };
    let is_key = after_key[1..].chars().next().is_none_or(char::is_whitespace);
    (width > 0 && is_key).then_some(width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slashes() -> Comments {
        Comments { line: vec!["// ".into()], block: Some(("/*".into(), "*/".into())), ..Default::default() }
    }

    #[test]
    fn a_line_comment_goes_on_as_it_is_written() {
        let next = |line: &str, comments: &Comments| line_marker(line, comments).map(|marker| (marker.indent + &marker.next, marker.empty));
        let hash = Comments { line: vec!["#".into()], ..Default::default() };
        let rem = Comments { line: vec!["rem ".into()], ..Default::default() };
        let c = Comments { line: vec!["C".into()], line_at_margin: true, ..Default::default() };
        for (line, comments, wanted) in [
            ("// a", &slashes(), Some(("// ", false))),
            ("    //  a", &slashes(), Some(("    //  ", false))),
            ("\t//a", &slashes(), Some(("\t//", false))),
            ("/// a", &slashes(), Some(("/// ", false))),
            ("//! a", &slashes(), Some(("//! ", false))),
            ("//(a)", &slashes(), Some(("//", false))),
            ("// ", &slashes(), Some(("// ", true))),
            ("//", &slashes(), Some(("//", true))),
            ("///", &slashes(), Some(("///", true))),
            ("//////////", &slashes(), None),
            ("a(); // b", &slashes(), None),
            ("/", &slashes(), None),
            ("# a", &hash, Some(("# ", false))),
            ("#: a", &hash, Some(("#: ", false))),
            ("#!/bin/sh", &hash, None),
            ("#[Attribute]", &hash, None),
            ("C a", &c, Some(("C ", false))),
            ("CALL a", &c, None),
            ("  C a", &c, None),
            ("REM a", &rem, Some(("REM ", false))),
            ("remove a", &rem, None),
            ("a", &Comments::default(), None),
        ] {
            assert_eq!(next(line, comments), wanted.map(|(next, empty)| (next.to_string(), empty)), "{line:?}");
        }
    }

    #[test]
    fn a_star_goes_on_only_in_a_comment() {
        for (text, wanted) in [
            ("/**", Some(" * ")),
            ("  /** a", Some("   * ")),
            ("/*", None),
            ("/** a */", None),
            ("/**\n * a", Some(" * ")),
            ("/*\n*", Some("* ")),
            ("/*\n**\ta", Some("**\t")),
            ("/**\n * a\n *   b", Some(" *   ")),
            ("/**\n * a\n */", None),
            ("/**\n */\n * a", None),
            ("a = b\n * c", None),
            ("* a", None),
            ("/**\n *a", None),
        ] {
            let doc = Document::new(None, ropey::Rope::from_str(text));
            let line = doc.len_lines() - 1;
            let before = text.rsplit('\n').next().unwrap();
            assert_eq!(star(&doc, line, before, &slashes()).as_deref(), wanted, "{text:?}");
        }
    }

    #[test]
    fn a_key_after_a_dash_is_where_the_next_goes() {
        for (line, wanted) in [
            ("- a: 1", Some(2)),
            ("  -   a: 1", Some(4)),
            ("- - a: 1", Some(4)),
            ("- a:", Some(2)),
            ("- \"a b\": 1", Some(2)),
            ("- 'a': 1", Some(2)),
            ("- a: b # c: d", Some(2)),
            ("- a", None),
            ("- a # b: c", None),
            ("- http://a", None),
            ("- \"a: b\"", None),
            ("- {a: 1}", None),
            ("- |", None),
            ("- # a: b", None),
            ("a: 1", None),
            ("-a: 1", None),
            ("-", None),
            ("", None),
        ] {
            assert_eq!(yaml_item(line), wanted, "{line:?}");
        }
    }
}
