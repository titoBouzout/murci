//! A `.tmPreferences` rewritten into what the plist reader downstream can
//! actually read.
//!
//! Compiled into the editor *and* into `build.rs` (`#[path]`), because both
//! stage `.tmPreferences` for the same reader and neither may be the one that
//! forgets: the build stages Sublime's and the third-party set's, and
//! [`crate::syntax::sublime`] stages the user's own folder before
//! `add_from_folder` reads it. One implementation, so a fix reaches both.
//!
//! Nothing crate-local may go in here: `build.rs` includes the file as a
//! module of its own and has no crate around it.

/// A `<![CDATA[…]]>` section rewritten as the escaped text it stands for.
///
/// The `plist` crate reads a plist with `quick-xml` and **skips CDATA events
/// outright**, so `<string><![CDATA[<!-- ]]></string>` comes back as the empty
/// string rather than as `<!-- `. Fifty-four of the `.tmPreferences` the build
/// stages are written that way, and among them are HTML's and XML's comment
/// tokens, C++'s and HTML's indentation patterns and ActionScript's *scope* —
/// every one of which arrived empty and silently answered for nothing. So the
/// section is unwrapped as the files are staged, into what the reader
/// downstream can read.
///
/// The `.tmTheme` schemes go through the same reader and are *not* rewritten:
/// checked, and not one of the twenty-seven has a CDATA section in it. The one
/// that greps as having one has the words "XML CDATA Tag" in a rule name.
///
/// Borrowed when there is nothing to do, which is most files.
pub fn uncdata(text: &str) -> std::borrow::Cow<'_, str> {
    const OPEN: &str = "<![CDATA[";
    const CLOSE: &str = "]]>";
    if !text.contains(OPEN) {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        out.push_str(&rest[..at]);
        let after = &rest[at + OPEN.len()..];
        // An unterminated section is not ours to repair: leave the rest of the
        // file exactly as it was and let the reader downstream say so.
        let Some(end) = after.find(CLOSE) else {
            out.push_str(&rest[at..]);
            return std::borrow::Cow::Owned(out);
        };
        for c in after[..end].chars() {
            match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                c => out.push(c),
            }
        }
        rest = &after[end + CLOSE.len()..];
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The section is unwrapped into the text it stands for, escaped so the
    /// reader downstream sees the same characters.
    ///
    /// This is what fifty-four of the staged `.tmPreferences` need: without it
    /// `quick-xml` skips the CDATA event outright and the `plist` crate hands
    /// back an empty string, so HTML's and XML's comment tokens, C++'s and
    /// HTML's indentation patterns and ActionScript's scope all arrived empty
    /// and silently answered for nothing.
    #[test]
    fn a_section_becomes_the_text_it_stands_for() {
        assert_eq!(uncdata("<string><![CDATA[<!-- ]]></string>"), "<string>&lt;!-- </string>");
        // The three that have to be escaped, and nothing else touched.
        assert_eq!(uncdata("<![CDATA[a & b < c > d]]>"), "a &amp; b &lt; c &gt; d");
        // More than one in a file, with text between them kept as it is.
        assert_eq!(
            uncdata("<a><![CDATA[<]]></a><b><![CDATA[>]]></b>"),
            "<a>&lt;</a><b>&gt;</b>"
        );
        // An empty section is an empty string, not a hole in the file.
        assert_eq!(uncdata("<k><![CDATA[]]></k>"), "<k></k>");
    }

    /// Nothing to do is the common case and costs no allocation: most of the
    /// files staged have no section in them at all.
    #[test]
    fn a_file_with_no_section_is_borrowed_whole() {
        let text = "<plist><dict><key>name</key><string>Comment</string></dict></plist>";
        assert!(matches!(uncdata(text), std::borrow::Cow::Borrowed(_)));
        assert_eq!(uncdata(text), text);
        // Text *outside* a section is never escaped — it is already XML, and
        // escaping it would double every entity in every file we stage.
        assert_eq!(uncdata("<a>&amp;</a>"), "<a>&amp;</a>");
    }

    /// An unterminated section is not ours to repair.
    ///
    /// The file is broken and the reader downstream is the one that gets to
    /// say so; rewriting it here would turn a parse error naming the file into
    /// a definition that quietly answers for nothing.
    #[test]
    fn an_unterminated_section_is_left_as_it_was() {
        assert_eq!(uncdata("<a><![CDATA[<!-- "), "<a><![CDATA[<!-- ");
        // Even after a good one: what was already rewritten stays rewritten,
        // and the wreckage from the opener onwards is handed over untouched.
        assert_eq!(
            uncdata("<![CDATA[<]]>then<![CDATA[oops"),
            "&lt;then<![CDATA[oops"
        );
    }

    /// A `]]>` with no opener before it is text, not a close.
    #[test]
    fn a_stray_close_is_just_text() {
        assert_eq!(uncdata("]]> alone"), "]]> alone");
    }
}
