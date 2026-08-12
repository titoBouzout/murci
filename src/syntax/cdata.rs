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
