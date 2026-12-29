//! JSON the user can write in: comments, and a trailing comma that does not
//! cost you the whole file.
//!
//! Every file in the user folder is documentation as much as it is
//! configuration — the built-in files carry a line above each entry saying
//! what it does — and plain JSON has nowhere to put that line. So each file is read
//! through here: `//` to end of line, `/* … */` across lines, and a comma
//! before a `]` or a `}` are all removed, and what is left is handed to
//! `serde_json` unchanged.
//!
//! Removed, not rewritten: comments become spaces of the same length and a
//! dropped comma becomes a space, so every byte offset survives and the line
//! and column in a parse error still point at the character the user has to
//! go and look at.
//!
//! Cost is one pass over the file, which is a few kilobytes read when it
//! changes — never per frame.

use crate::state::document::BYTE_ORDER_MARK;

/// Strip comments and trailing commas, keeping every other byte where it was.
pub fn strip(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    // Where the last non-space character landed in `out`, so a trailing comma
    // can be found again once we know a `]` or `}` follows it.
    let mut last: Option<usize> = None;
    // Notepad and Visual Studio may start a file with one.
    if text.starts_with(BYTE_ORDER_MARK) {
        i = BYTE_ORDER_MARK.len_utf8();
        out.extend(std::iter::repeat_n(' ', i));
    }
    while i < bytes.len() {
        match bytes[i] {
            // A string is copied verbatim: `//` inside one is two characters
            // of a path, not the start of a comment.
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                let end = i.min(bytes.len());
                last = Some(out.len());
                out.push_str(&text[start..end]);
            }
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    out.push(' ');
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let start = i;
                i += 2;
                while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                // Newlines are kept so the reported line number does not slide
                // up by the height of the comment.
                for byte in &bytes[start..i] {
                    out.push(if *byte == b'\n' { '\n' } else { ' ' });
                }
            }
            b']' | b'}' => {
                if let Some(at) = last
                    && out.as_bytes().get(at) == Some(&b',') {
                        out.replace_range(at..at + 1, " ");
                    }
                last = Some(out.len());
                out.push(bytes[i] as char);
                i += 1;
            }
            byte => {
                if !byte.is_ascii_whitespace() {
                    last = Some(out.len());
                }
                // Multi-byte characters are copied whole: only ASCII is
                // meaningful to the grammar, and a UTF-8 tail byte is never
                // one of the cases above.
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i] & 0xc0) == 0x80 {
                    i += 1;
                }
                out.push_str(&text[start..i]);
            }
        }
    }
    out
}

/// One `"name": value` of the object a file is, by where it is in the text.
struct Member {
    name: String,
    start: usize,
    value: std::ops::Range<usize>,
}

/// The next thing in stripped text that is not space or a comma.
fn past_gap(bytes: &[u8], mut at: usize) -> usize {
    while bytes.get(at).is_some_and(|b| b.is_ascii_whitespace() || *b == b',') {
        at += 1;
    }
    at
}

/// Where the value, or the name, that starts at `at` stops: at what ends one at
/// this depth, with the space before that still in it.
fn value_end(bytes: &[u8], mut at: usize) -> usize {
    let mut depth = 0usize;
    while let Some(&byte) = bytes.get(at) {
        match byte {
            b'"' => {
                at += 1;
                while bytes.get(at).is_some_and(|b| *b != b'"') {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
            }
            b'[' | b'{' => depth += 1,
            b']' | b'}' if depth == 0 => break,
            b']' | b'}' => depth -= 1,
            b',' | b':' if depth == 0 => break,
            _ => {}
        }
        at += 1;
    }
    at
}

/// The entries of the object `text` is, and where its closing brace stands.
/// `text` has parsed as an object: this only finds where things are.
fn members(text: &str) -> Option<(Vec<Member>, usize)> {
    let plain = strip(text);
    let bytes = plain.as_bytes();
    let skip = |at: usize| past_gap(bytes, at);
    let value_end = |at: usize| value_end(bytes, at);
    let mut at = skip(plain.find('{')? + 1);
    let mut out = Vec::new();
    while *bytes.get(at)? != b'}' {
        let start = at;
        let colon = value_end(at);
        let name = serde_json::from_str(plain.get(start..colon)?.trim()).ok()?;
        let from = skip(colon + 1);
        let to = value_end(from);
        let to = from + plain.get(from..to)?.trim_end().len();
        out.push(Member { name, start, value: from..to });
        at = skip(to);
    }
    Some((out, at))
}

/// The file with one entry changed, and every other byte the user's own: their
/// comments, their order, names this build has never heard of. `None` takes
/// the entry out. An entry written new gets `doc` on the line above it.
///
/// `text` has to have parsed as an object already; anything else is `None`.
pub fn put(text: &str, name: &str, value: Option<&str>, doc: &str) -> Option<String> {
    with_its_breaks(text, |text| put_entry(text, name, value, doc))
}

/// Change a file whose lines all end as Windows ends them, and end those that
/// are new in the same way.
fn with_its_breaks(text: &str, change: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    let plain = text.replace("\r\n", "\n");
    match text.len() - plain.len() {
        breaks if breaks > 0 && breaks == plain.matches('\n').count() => change(&plain).map(|out| out.replace('\n', "\r\n")),
        _ => change(text),
    }
}

fn put_entry(text: &str, name: &str, value: Option<&str>, doc: &str) -> Option<String> {
    let (members, close) = members(text)?;
    let mut out = text.to_string();
    // The last of two of one name, which is the one a reader goes by.
    match (members.iter().rfind(|m| m.name == name), value) {
        (Some(member), Some(value)) => out.replace_range(member.value.clone(), value),
        (None, None) => {}
        (Some(member), None) => {
            let said = format!("// {doc}");
            let before = text[..member.start].trim_end();
            let mut from = match before.ends_with(&said) {
                true => before.len() - said.len(),
                false => member.start,
            };
            // The line it is on goes with it, when nothing else is on it.
            let line = text[..from].rfind('\n').map_or(0, |at| at + 1);
            if text[line..from].trim().is_empty() {
                from = line;
            }
            // A comment between the value and its comma goes with them: the
            // comma left by itself is an entry with nothing in it.
            let to = member.value.end;
            let mut to = comma_after(text, to, close).map_or(to, |comma| comma + 1);
            let rest = &text[to..];
            let blank = rest.len() - rest.trim_start_matches([' ', '\t', '\r']).len();
            if rest[blank..].starts_with('\n') && from == line {
                to += blank + 1;
            }
            out.replace_range(from..to, "");
            // And the one before it of the same name, which would answer now.
            return put_entry(&out, name, None, doc);
        }
        (None, Some(value)) => {
            let at = text[..close].trim_end().len();
            let entry = format!("\n\n  // {doc}\n  {name:?}: {value}\n");
            out.replace_range(at..close, &entry);
            if let Some(last) = members.last()
                && comma_after(text, last.value.end, close).is_none()
            {
                out.insert(last.value.end, ',');
            }
        }
    }
    Some(out)
}

/// A string of an array, and where it is in the text.
type Item = (String, std::ops::Range<usize>);

/// The strings of the array `text` is and where each stands, with where its
/// brackets open and close. `text` has parsed as an array of strings.
fn items(text: &str) -> Option<(Vec<Item>, usize, usize)> {
    let plain = strip(text);
    let bytes = plain.as_bytes();
    let open = plain.find('[')?;
    let mut at = past_gap(bytes, open + 1);
    let mut out = Vec::new();
    while *bytes.get(at)? != b']' {
        let to = value_end(bytes, at);
        let to = at + plain.get(at..to)?.trim_end().len();
        out.push((serde_json::from_str(plain.get(at..to)?).ok()?, at..to));
        at = past_gap(bytes, to);
    }
    Some((out, open, at))
}

/// The end of the line `at` is on, when nothing but a `//` comment is left on it.
fn line_done(text: &str, at: usize) -> Option<usize> {
    let end = text[at..].find('\n').map(|end| at + end)?;
    let rest = text[at..end].trim();
    (rest.is_empty() || rest.starts_with("//")).then_some(end)
}

/// An array of strings brought to hold `wanted`: what is gone is taken out,
/// what is new goes in after what comes before it in `wanted`, and every other
/// byte is the user's own. `None` when it could not be done that way.
pub fn put_list(text: &str, wanted: &[String]) -> Option<String> {
    with_its_breaks(text, |text| put_items(text, wanted))
}

fn put_items(text: &str, wanted: &[String]) -> Option<String> {
    let mut out = text.to_string();
    let mut seen = std::collections::HashSet::new();
    let (held, _, close) = items(text)?;
    let gone: Vec<_> = held.iter().filter(|(item, _)| !wanted.contains(item) || !seen.insert(item)).collect();
    for (_, at) in gone.into_iter().rev() {
        let mut to = comma_after(text, at.end, close).map_or(at.end, |comma| comma + 1);
        let line = text[..at.start].rfind('\n').map_or(0, |at| at + 1);
        let mut from = at.start;
        // A line of its own goes whole, with what was said about it there.
        if text[line..from].trim().is_empty()
            && let Some(end) = line_done(text, to)
        {
            (from, to) = (line, end + 1);
        }
        out.replace_range(from..to, "");
    }
    for (index, item) in wanted.iter().enumerate() {
        let (held, open, close) = items(&out)?;
        if held.iter().any(|(there, _)| there == item) {
            continue;
        }
        let item = serde_json::to_string(item).ok()?;
        let before = index.checked_sub(1).and_then(|at| held.iter().find(|(there, _)| *there == wanted[at]));
        let last = held.is_empty() || before.is_some_and(|(_, at)| held.last().is_some_and(|(_, end)| end == at));
        // Straight after the comma of the one before, or the bracket.
        let after = match before {
            Some((_, at)) => comma_after(&out, at.end, close).map_or(Err(at.end), |comma| Ok(comma + 1)),
            None => Ok(open + 1),
        };
        let comma = if last { "" } else { "," };
        match after {
            Ok(at) => match line_done(&out, at) {
                Some(end) => out.insert_str(end, &format!("\n  {item}{comma}")),
                None if held.is_empty() && out[at..close].trim().is_empty() => {
                    out.replace_range(at..close, &format!("\n  {item}\n"))
                }
                None => out.insert_str(at, &format!(" {item}{comma}")),
            },
            Err(at) => {
                match line_done(&out, at) {
                    Some(end) => out.insert_str(end, &format!("\n  {item}")),
                    None => out.insert_str(at, &format!(" {item}")),
                }
                out.insert(at, ',');
            }
        }
    }
    let back: Vec<String> = from_str(&out).ok()?;
    (back.iter().all(|item| wanted.contains(item)) && wanted.iter().all(|item| back.contains(item))).then_some(out)
}

/// Where the comma after the value ending at `at` is, past any comment, in an
/// object closed at `close`.
fn comma_after(text: &str, at: usize, close: usize) -> Option<usize> {
    // Something after the last comma, or `strip` would drop it as a trailing one.
    let plain = strip(&format!("{}0", &text[..close]));
    let rest = &plain[at..];
    let gap = rest.len() - rest.trim_start().len();
    rest[gap..].starts_with(',').then_some(at + gap)
}

/// Parse a user file. The one entry point, so no loader can forget that these
/// files are allowed to have comments in them.
pub fn from_str<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(&strip(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is written into a file of Windows ends its lines as the rest does.
    #[test]
    fn a_file_keeps_how_its_lines_end() {
        let windows = |text: &str| text.replace('\n', "\r\n");
        let text = "{\n  // mine\n  \"a\": 1\n}\n";
        for (name, value) in [("b", Some("[\n    2\n  ]")), ("a", Some("2")), ("a", None)] {
            assert_eq!(super::put(&windows(text), name, value, "says"), super::put(text, name, value, "says").as_deref().map(windows));
        }
        let (list, wanted) = ("[\n  \"b\", // why\n  \"c\"\n]\n", ["a", "b", "d"].map(String::from));
        assert_eq!(super::put_list(&windows(list), &wanted), super::put_list(list, &wanted).as_deref().map(windows));
    }

    #[test]
    fn comments_go_and_offsets_stay() {
        let text = "{\n  // how big\n  \"font_size\": 14, /* points */\n}\n";
        let stripped = strip(text);
        assert_eq!(stripped.len(), text.len());
        assert_eq!(stripped.lines().count(), text.lines().count());
        let value: serde_json::Value = from_str(text).unwrap();
        assert_eq!(value["font_size"], 14);
    }

    /// A `//` inside a string is two characters of a URL.
    #[test]
    fn slashes_inside_strings_survive() {
        let value: serde_json::Value =
            from_str(r#"{ "url": "https://example.com/x", "s": "a /* b */ c" }"#).unwrap();
        assert_eq!(value["url"], "https://example.com/x");
        assert_eq!(value["s"], "a /* b */ c");
    }

    #[test]
    fn trailing_commas_are_forgiven() {
        let value: serde_json::Value =
            from_str("{ \"a\": [1, 2, 3, ], \"b\": 4, }").unwrap();
        assert_eq!(value["a"][2], 3);
        assert_eq!(value["b"], 4);
    }

    /// A comma that is not trailing is still a comma.
    #[test]
    fn ordinary_commas_are_left_alone() {
        let value: serde_json::Value = from_str(r#"{ "a": 1, "b": 2 }"#).unwrap();
        assert_eq!(value["b"], 2);
    }

    /// Changing one answer changes that answer's bytes and no others.
    #[test]
    fn one_entry_changes_and_the_rest_stays_as_it_was_typed() {
        let text = "{ // mine\n  \"a\": 1, // why, one\n  \"odd\": [1, {\"a\": 2}],\n  /* é */ \"b\": \"x,}\" // last\n}\n";
        let put = |text: &str, name: &str, value: Option<&str>| {
            let out = put(text, name, value, "says").unwrap();
            let _: serde_json::Value = from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
            out
        };
        assert_eq!(put(text, "a", Some("7")), text.replace("\"a\": 1", "\"a\": 7"));
        assert_eq!(put(text, "b", Some("[2]")), text.replace("\"x,}\"", "[2]"));
        assert_eq!(put(text, "gone", None), text);

        let added = put(text, "c", Some("3"));
        assert!(added.contains("\"x,}\", // last\n\n  // says\n  \"c\": 3\n}"), "{added}");
        assert_eq!(put(&added, "c", None).replace("\"x,}\",", "\"x,}\"").replace("last\n\n}", "last\n}"), text);

        for gone in ["a", "odd", "b"] {
            let value: serde_json::Value = from_str(&put(text, gone, None)).unwrap();
            assert!(value.get(gone).is_none());
            assert_eq!(value.as_object().unwrap().len(), 2);
        }
        for text in ["{}", "{\n}\n", "{ \"a\": 1, }", "{ \"a\": 1, // x, y\n }", "// top\n{ \"a\": 1 // x, y\n }"] {
            let value: serde_json::Value = from_str(&put(text, "z", Some("true"))).unwrap();
            assert_eq!(value["z"], true, "{text}");
        }
    }

    /// Any mix of comments, commas and names changes in the one entry asked
    /// about, and is still a file that reads.
    #[test]
    fn any_file_that_reads_still_reads_with_an_entry_changed() {
        let mut roll = crate::testing::dice(3);
        let gaps = ["", " ", "\n", " /* x, y */ ", " // z, } \n", "/*,*/"];
        let values = ["1", "\"a,}\"", "[1, /* , */ 2]", "{\"a\": 3,}", "\"//\""];
        for _ in 0..3000 {
            let mut text = format!("{}{{", gaps[roll(gaps.len())]);
            let count = roll(4);
            for at in 0..count {
                let mut gap = || gaps[roll(gaps.len())];
                text += &format!("{}\"{}\"{}:{}", gap(), ["a", "b", "c"][at], gap(), gap());
                text += values[roll(values.len())];
                text += gaps[roll(gaps.len())];
                if at + 1 < count || roll(2) == 0 {
                    text += ",";
                }
            }
            text += &format!("{}}}{}", gaps[roll(gaps.len())], gaps[roll(gaps.len())]);
            let mut wanted: serde_json::Map<String, serde_json::Value> = from_str(&text).unwrap();
            let name = ["a", "b", "c", "d"][roll(4)];
            let value = (roll(2) == 0).then_some("[7]");
            let out = put(&text, name, value, "says").unwrap();
            match value {
                Some(_) => wanted.insert(name.into(), serde_json::json!([7])),
                None => wanted.remove(name),
            };
            let got: serde_json::Map<String, serde_json::Value> =
                from_str(&out).unwrap_or_else(|e| panic!("{e}: {name} {value:?}\n{text}\n->\n{out}"));
            assert_eq!(got, wanted, "{text}\n->\n{out}");
        }
        let twice = put("{\"a\": 1, \"a\": 2}", "a", None, "").unwrap();
        assert_eq!(from_str::<serde_json::Value>(&twice).unwrap(), serde_json::json!({}));
    }

    #[test]
    fn a_list_keeps_what_is_said_about_its_entries() {
        let put = |text: &str, wanted: &[&str]| {
            put_list(text, &wanted.iter().map(|w| w.to_string()).collect::<Vec<_>>()).unwrap()
        };
        let text = "// my words\n[\n  // from work\n  \"b\", // why b\n  \"d\" // why d\n]\n";
        assert_eq!(put(text, &["b", "d"]), text);
        assert_eq!(put(text, &["b", "c", "d"]), text.replace("why b\n", "why b\n  \"c\",\n"));
        assert_eq!(put(text, &["a", "b", "d"]), text.replace("[\n", "[\n  \"a\",\n"));
        assert_eq!(put(text, &["b", "d", "e"]), text.replace("\"d\" // why d\n", "\"d\", // why d\n  \"e\"\n"));
        assert_eq!(put(text, &["d"]), text.replace("  \"b\", // why b\n", ""));
        assert_eq!(put("// none\n[]\n", &["a"]), "// none\n[\n  \"a\"\n]\n");
        assert_eq!(put("[\"a\", \"c\"]", &["a", "b", "c", "d"]), "[\"a\", \"b\", \"c\", \"d\"]");

        let mut roll = crate::testing::dice(9);
        let gaps = ["", " ", "\n", " /* x, ] */ ", " // z, ] \n", "/*,*/"];
        for _ in 0..3000 {
            let mut text = format!("{}[", gaps[roll(gaps.len())]);
            let count = roll(5);
            for at in 0..count {
                text += &format!("{}\"{}\"{}", gaps[roll(gaps.len())], ["a", "b]", "c", "//d"][roll(4)], gaps[roll(gaps.len())]);
                text += if at + 1 < count || roll(2) == 0 { "," } else { "" };
            }
            text += &format!("{}]", gaps[roll(gaps.len())]);
            let wanted: Vec<&str> = ["a", "aa", "b]", "c", "//d", "é"].into_iter().filter(|_| roll(2) == 0).collect();
            let out = put_list(&text, &wanted.iter().map(|w| w.to_string()).collect::<Vec<_>>());
            assert!(out.is_some(), "{wanted:?} {text}");
        }
    }

    /// Read as if it were not there, and still there after a change.
    #[test]
    fn a_byte_order_mark_is_no_mistake() {
        let text = "\u{feff}{\r\n  \"a\": 1, // one\r\n}\r\n";
        assert_eq!(strip(text).len(), text.len());
        assert_eq!(from_str::<serde_json::Value>(text).unwrap(), serde_json::json!({"a": 1}));
        let put = put(text, "b", Some("2"), "").unwrap();
        assert!(put.starts_with("\u{feff}{"));
        assert_eq!(from_str::<serde_json::Value>(&put).unwrap(), serde_json::json!({"a": 1, "b": 2}));
        assert!(put_list("\u{feff}[\"a\"]", &["a".into(), "b".into()]).unwrap().starts_with("\u{feff}["));
        assert!(strip("\u{feff}").trim().is_empty());
    }

    #[test]
    fn non_ascii_survives() {
        let value: serde_json::Value = from_str("{ \"a\": \"héllo — ok\" } // ünicode").unwrap();
        assert_eq!(value["a"], "héllo — ok");
    }
}
