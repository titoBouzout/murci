//! JSON the user can write in: comments, and a trailing comma that does not
//! cost you the whole file.
//!
//! Every file in the user folder is documentation as much as it is
//! configuration — the templates ship with a line above each entry saying what
//! it does — and plain JSON has nowhere to put that line. So each file is read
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

/// Strip comments and trailing commas, keeping every other byte where it was.
pub fn strip(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    // Where the last non-space character landed in `out`, so a trailing comma
    // can be found again once we know a `]` or `}` follows it.
    let mut last: Option<usize> = None;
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
                if let Some(at) = last {
                    if out.as_bytes().get(at) == Some(&b',') {
                        out.replace_range(at..at + 1, " ");
                    }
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

/// Parse a user file. The one entry point, so no loader can forget that these
/// files are allowed to have comments in them.
pub fn from_str<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(&strip(text))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn non_ascii_survives() {
        let value: serde_json::Value = from_str("{ \"a\": \"héllo — ok\" } // ünicode").unwrap();
        assert_eq!(value["a"], "héllo — ok");
    }
}
