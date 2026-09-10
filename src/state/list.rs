//! What a list marker is, and what the line after one begins with.
//!
//! **Textual, and deliberately.** Nothing in a `.sublime-syntax` says what a
//! list is — Sublime's metadata answers about indentation and comments and
//! nothing else — so a list has to be read out of the line itself. Which is
//! also what makes it work in a file nobody has written a definition for.
//!
//! **Asked in prose only**, and that is the caller's to decide
//! ([`crate::syntax::SyntaxRules::text_scope`]): a `-` at the front of a line
//! is an item in Markdown and is a minus sign, a flag or a YAML sequence entry
//! in code. Nothing here knows which kind of file it is looking at.
//!
//! One line, read once per Return, and no regex: the whole grammar is a run of
//! `>` quotes, one bullet or one number, and an optional task box.

/// A list marker, and what the marker on the line after it reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    /// The line's leading whitespace, which the next line keeps.
    pub indent: String,
    /// The marker as it is written here, after that indent. What Return
    /// removes when the item turns out to be empty.
    pub text: String,
    /// What the next item begins with: the same bullet, the next number, an
    /// unticked box.
    pub next: String,
    /// Whether the item has anything in it. An empty one ends the list rather
    /// than opening another empty one under it.
    pub empty: bool,
}

/// The marker `line` begins with, or `None` for a line that is not a list.
///
/// `line` is the text up to the caret, not the whole line: what follows the
/// caret is going down to the next line and has nothing to say about whether
/// this one is an item.
pub fn marker(line: &str) -> Option<Marker> {
    let content = line.trim_start_matches([' ', '\t']);
    let indent: String = line[..line.len() - content.len()].to_string();
    let mut rest = content;
    let mut next = String::new();

    // Quote markers nest — `> > like this` — and each one may or may not have
    // a space after it. Whatever it has here is what the next line gets.
    while let Some(after) = rest.strip_prefix('>') {
        next.push('>');
        let spaces = leading_spaces(after);
        next.push_str(spaces);
        rest = &after[spaces.len()..];
    }
    // Then at most one item marker: a bullet, or a number. A bullet with
    // nothing after it is a `---` rule or a `*/`, not a list, so the space is
    // what makes it one.
    if let Some(bullet) = rest.chars().next().filter(|c| "-*+".contains(*c)) {
        let after = &rest[bullet.len_utf8()..];
        let spaces = leading_spaces(after);
        if !spaces.is_empty() {
            next.push(bullet);
            next.push_str(spaces);
            rest = &after[spaces.len()..];
            // A task box comes back unticked: the next thing to do is not done.
            if let Some(after) = ["[ ]", "[x]", "[X]"]
                .into_iter()
                .find_map(|ticked| rest.strip_prefix(ticked))
                .filter(|after| !leading_spaces(after).is_empty())
            {
                let spaces = leading_spaces(after);
                next.push_str("[ ]");
                next.push_str(spaces);
                rest = &after[spaces.len()..];
            }
        }
    } else if let Some((number, delimiter, after)) = ordered(rest) {
        let spaces = leading_spaces(after);
        if !spaces.is_empty() {
            next.push_str(&format!("{}{delimiter}{spaces}", number.saturating_add(1)));
            rest = &after[spaces.len()..];
        }
    }

    // Nothing matched: an ordinary line.
    if next.is_empty() {
        return None;
    }
    let marked = content.len() - rest.len();
    Some(Marker {
        indent,
        text: content[..marked].to_string(),
        next,
        empty: rest.trim().is_empty(),
    })
}

/// The spaces and tabs at the front of `text`.
fn leading_spaces(text: &str) -> &str {
    let rest = text.trim_start_matches([' ', '\t']);
    &text[..text.len() - rest.len()]
}

/// A numbered item's number, what closes it, and what is left after it.
///
/// Bounded at the width a number in a list plausibly has: past that it is not
/// an item, it is data, and parsing it would be asking for an overflow to
/// think about.
fn ordered(text: &str) -> Option<(u32, char, &str)> {
    const DIGITS: usize = 9;

    let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() || digits.len() > DIGITS {
        return None;
    }
    let rest = &text[digits.len()..];
    let delimiter = rest.chars().next().filter(|c| *c == '.' || *c == ')')?;
    Some((digits.parse().ok()?, delimiter, &rest[delimiter.len_utf8()..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next_of(line: &str) -> Option<String> {
        marker(line).map(|m| format!("{}{}", m.indent, m.next))
    }

    #[test]
    fn a_bullet_carries_down_with_its_indent() {
        assert_eq!(next_of("- item").as_deref(), Some("- "));
        assert_eq!(next_of("  - nested").as_deref(), Some("  - "));
        assert_eq!(next_of("\t* starred").as_deref(), Some("\t* "));
        assert_eq!(next_of("+  wide").as_deref(), Some("+  "));
    }

    #[test]
    fn a_number_carries_down_as_the_next_one() {
        assert_eq!(next_of("1. first").as_deref(), Some("2. "));
        assert_eq!(next_of("  9) ninth").as_deref(), Some("  10) "));
        assert_eq!(next_of("0. zeroth").as_deref(), Some("1. "));
    }

    #[test]
    fn a_task_box_comes_back_unticked() {
        assert_eq!(next_of("- [x] done").as_deref(), Some("- [ ] "));
        assert_eq!(next_of("- [ ] todo").as_deref(), Some("- [ ] "));
    }

    #[test]
    fn a_quote_carries_down_and_nests() {
        assert_eq!(next_of("> quoted").as_deref(), Some("> "));
        assert_eq!(next_of("> > deeper").as_deref(), Some("> > "));
        assert_eq!(next_of("> - a list in a quote").as_deref(), Some("> - "));
    }

    /// The space after the bullet is what makes it one. Without it a `-` is a
    /// rule, a minus sign or the start of a `-->`, and none of those are a
    /// list somebody is in the middle of writing.
    #[test]
    fn a_bullet_needs_a_space_after_it() {
        assert_eq!(marker("---"), None);
        assert_eq!(marker("-1"), None);
        assert_eq!(marker("*/"), None);
        assert_eq!(marker("1.5"), None);
        assert_eq!(marker("ordinary prose"), None);
        assert_eq!(marker(""), None);
    }

    /// An item with nothing in it says so, because Return there ends the list.
    #[test]
    fn an_item_knows_whether_it_is_empty() {
        assert!(marker("- ").expect("a bullet").empty);
        assert!(marker("  1. ").expect("a number").empty);
        assert!(!marker("- something").expect("a bullet").empty);
        assert_eq!(marker("- ").expect("a bullet").text, "- ");
    }

    /// What is read is the text up to the caret: a caret in the middle of an
    /// item is still in an item.
    #[test]
    fn the_marker_is_read_from_what_is_behind_the_caret() {
        let m = marker("- half").expect("a bullet");
        assert_eq!(m.next, "- ");
        assert!(!m.empty);
    }
}
