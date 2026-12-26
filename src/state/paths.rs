//! Finding a file name inside a line of text.
//!
//! What a person points at when they say "open that" is almost never a path as
//! the filesystem would spell it. It is `../lib/util.js` in an import, `src/
//! main.rs:42:5` in a compiler's complaint, `<stdio.h>` in an include, a name
//! in quotes in a JSON file, or a `file://` URI a terminal pasted. This module
//! turns any of those into a [`Spec`] — the text of the path, plus the place
//! inside the file that was named — and nothing here touches the filesystem:
//! *where* such a path might actually live is [`Spec::candidates`], and trying
//! them is the fs worker's job, off the UI thread.
//!
//! Everything here is bounded by the length of one line, which is what the
//! caret is standing in the middle of.

use std::path::{Path, PathBuf};

/// A path pulled out of the text, and the place in it that was named.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    /// The path as the text spelled it — relative, absolute, `~`-prefixed or
    /// anything else. Never a line number: that has been split off.
    pub text: String,
    /// 1-based, from a `:42` or a `#L42` suffix.
    pub line: Option<usize>,
    /// 1-based, from the `:5` after that.
    pub col: Option<usize>,
}

/// Characters that end a path when nothing quoted it. Whitespace ends one too.
///
/// Quotes and brackets are here because they are what usually surrounds a path
/// rather than what is in one; `*?|<>` because no path anyone types has them.
/// `:` is deliberately absent — it is how `file:42` says which line — and so
/// are `.`, `-`, `_`, `~`, `@`, `+`, `#`, `%` and `$`, which are ordinary
/// characters in the names of real files.
const DELIMITERS: &[char] = &[
    '"', '\'', '`', '<', '>', '|', '*', '?', '(', ')', '[', ']', '{', '}', ',', ';', '=', '!',
];

/// Junk a path picks up from the sentence around it: the full stop that ended
/// the line, the colon before the message, the comma between two names.
const TRAILING: &[char] = &['.', ',', ':', ';', '!', '?', '\'', '"', '`', ')', ']', '}', '>'];

/// Whether this is something the desktop's browser should have rather than the
/// editor. Checked before anything else, because `https://x/y` is full of the
/// characters a path is made of and is not a path.
pub fn is_url(text: &str) -> bool {
    ["http://", "https://", "ftp://", "mailto:", "ssh://"]
        .iter()
        .any(|scheme| text.starts_with(scheme))
}

/// The file a `file:` URI names, and the place in it, or nothing when the URI
/// is not one.
///
/// A URI is a path that has been spelled for a browser, and a language server
/// writes its links that way: the answer for `"".replace` links its parameter
/// as `[searchValue](file:///…/lib.es5.d.ts#L1234%2C33)`. That is a file on
/// this disk at a line and a column — the editor's, not the desktop's — so a
/// URL is asked this before it is handed to a browser.
pub fn file_uri(url: &str) -> Option<Spec> {
    if !url.starts_with("file://") {
        return None;
    }
    // A `#` in the name of the file is spelled `%23`: what follows one is a
    // place in it, or a section, which is no place this editor knows.
    let Some((file, place)) = url.split_once('#') else { return spec(url) };
    let place = unescape(place).and_then(|place| place_named(place.strip_prefix('L').unwrap_or(&place)));
    let spec = spec(file)?;
    Some(match place {
        Some((line, col)) => Spec { line: Some(line), col, ..spec },
        None => spec,
    })
}

/// The line, and the column where there is one, of `42`, `42,5` and `42C5`.
/// Of a run of them, where it starts.
fn place_named(text: &str) -> Option<(usize, Option<usize>)> {
    let start = text.split_once('-').map_or(text, |(start, _)| start);
    match start.split_once([',', ':', 'C']) {
        Some((line, col)) => Some((line.parse().ok()?, col.parse().ok())),
        None => Some((start.parse().ok()?, None)),
    }
}

/// A whole run of text read as one name — a line of a selection, or a line of
/// a list of paths — rather than the path-shaped run inside it.
///
/// What `alt+d` asks first of every line it was given: a file listed on a line
/// of its own is that line, spaces trimmed, `:42:5` split off like anywhere
/// else. It is asked *before* the run around the caret because a name can hold
/// the characters [`bare`] stops at — a folder with a comma in it, a file in
/// quotes — and the line already says where the name ends. When it is not a
/// file, the caller falls back to the run, which is what a line of code needs.
pub fn whole(line: &str) -> Option<Spec> {
    let text = line.trim();
    (!text.is_empty()).then(|| spec(text)).flatten()
}

/// The path-like run of text around a column of one line.
///
/// `col` is a character index into `line`; a caret sitting just past the end of
/// a name still finds it, which is where a caret usually is after
/// double-clicking one.
pub fn spec_at(line: &str, col: usize) -> Option<Spec> {
    span_at(line, col).map(|(_, _, spec)| spec)
}

/// The same, with the columns the run covers — what a link has to know to
/// underline itself. The span is the text as written, punctuation the sentence
/// left on the end taken off: `src/main.rs:42:5` out of
/// `src/main.rs:42:5: expected ';'`, so the line and column the reader can see
/// are part of what is underlined and the colon after them is not.
///
/// Character indices into `line`, half-open, and bounded by it like everything
/// else here.
pub fn span_at(line: &str, col: usize) -> Option<(usize, usize, Spec)> {
    let chars: Vec<char> = line.chars().collect();
    let col = col.min(chars.len());
    let (from, mut to) = quoted(&chars, col).or_else(|| bare(&chars, col))?;
    let raw: String = chars[from..to].iter().collect();
    let spec = spec(&raw)?;
    // What `spec` trimmed off the end of the string, trimmed off the span too.
    // A URL keeps whatever it was given: its own trailing rules are `link_at`'s.
    if !is_url(&spec.text) {
        while to > from && TRAILING.contains(&chars[to - 1]) {
            to -= 1;
        }
    }
    (to > from && col >= from && col <= to).then_some((from, to, spec))
}

/// A run the text itself delimited: `"…"`, `'…'`, `` `…` ``, `<…>`.
///
/// Taken first because it is the only form that can hold a space, and because
/// what is between the quotes is exactly what the author meant by the name —
/// no guessing about where it ends. The innermost pair containing the column
/// wins, so a quoted name inside a longer quoted line is the one that is read.
fn quoted(chars: &[char], col: usize) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for (open, close) in [('"', '"'), ('\'', '\''), ('`', '`'), ('<', '>')] {
        let mut start: Option<usize> = None;
        for (index, &c) in chars.iter().enumerate() {
            match start {
                // A pair closed: does it hold the column, and is it the
                // tightest one found so far?
                Some(at) if c == close => {
                    if at < col && col <= index {
                        let width = index - at;
                        if best.is_none_or(|(a, b)| width < b - a) {
                            best = Some((at + 1, index));
                        }
                    }
                    start = None;
                }
                Some(_) => {}
                None if c == open => start = Some(index),
                None => {}
            }
        }
    }
    let (mut from, mut to) = best?;
    // The whitespace inside the quotes is not part of the name, and so is not
    // part of the span either.
    while from < to && chars[from].is_whitespace() {
        from += 1;
    }
    while to > from && chars[to - 1].is_whitespace() {
        to -= 1;
    }
    let text: String = chars[from..to].iter().collect();
    // `<div>` and `<T>` are quoted runs by this rule and are not files. A name
    // has to look like one: a separator or a suffix somewhere in it.
    let looks_like_a_path = text.contains('/') || text.contains('.');
    (!text.is_empty() && looks_like_a_path).then_some((from, to))
}

/// The run of non-delimiter characters the column stands in.
fn bare(chars: &[char], col: usize) -> Option<(usize, usize)> {
    let boundary = |c: char| c.is_whitespace() || DELIMITERS.contains(&c);
    // A caret just past the end of a name belongs to that name; one sitting on
    // a boundary with a name before it does too.
    let start_at = match chars.get(col) {
        Some(&c) if !boundary(c) => col,
        _ => col.checked_sub(1).filter(|&i| !boundary(chars[i]))?,
    };
    let mut from = start_at;
    while from > 0 && !boundary(chars[from - 1]) {
        from -= 1;
    }
    let mut to = start_at;
    while to < chars.len() && !boundary(chars[to]) {
        to += 1;
    }
    (to > from).then_some((from, to))
}

/// The name, the line and the column of `x.rs:42:5`, or of `x.rs:42`. A `:`
/// with anything but digits after it is part of the name.
pub fn placed(text: &str) -> Option<(&str, usize, Option<usize>)> {
    let last = |text: &'_ str| text.rsplit_once(':').filter(|(head, _)| !head.is_empty()).and_then(|(head, tail)| Some((head.len(), tail.parse().ok()?)));
    let (end, number) = last(text)?;
    Some(match last(&text[..end]) {
        Some((name, line)) => (&text[..name], line, Some(number)),
        None => (&text[..end], number, None),
    })
}

/// The raw run, cleaned: scheme off the front, sentence punctuation off the
/// back, and any `:line:col` or `#Lline` split out of it.
fn spec(raw: &str) -> Option<Spec> {
    let mut text = raw.trim().to_string();
    if is_url(&text) {
        return Some(Spec { text, line: None, col: None });
    }
    // A URI a terminal or a file manager pasted.
    if let Some(rest) = text.strip_prefix("file://") {
        text = named(rest).unwrap_or_else(|| rest.to_string());
    }
    while text.ends_with(TRAILING) {
        text.pop();
    }
    // `#L42` — how a forge writes a line number — and then `:42:5`, which is
    // how every compiler, linter and grep in the world writes one.
    let mut line = None;
    let mut col = None;
    if let Some((head, tail)) = text.rsplit_once("#L")
        && let Some((number, rest)) = place_named(tail)
    {
        (line, col) = (Some(number), rest);
        text = head.to_string();
    }
    // Skipped when a `#L` already said where to go: the place is named once.
    if line.is_none()
        && let Some((head, at, across)) = placed(&text)
    {
        (line, col) = (Some(at), across);
        text = head.to_string();
    }
    while text.ends_with(TRAILING) {
        text.pop();
    }
    // A run of pure punctuation, or a bare number somebody's caret landed on.
    if text.is_empty() || text.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(Spec { text, line, col })
}

/// Percent-decoding. `None` when what comes out is not text this platform can
/// name a file with. The one decoder: every URI the editor reads comes here.
pub fn unescape(text: &str) -> Option<String> {
    percent_encoding::percent_decode_str(text).decode_utf8().ok().map(|text| text.into_owned())
}

/// The file a `file://` URI names on this machine.
pub fn of_uri(uri: &str) -> Option<PathBuf> {
    named(uri.strip_prefix("file://")?).map(|path| crate::disk::spelled(Path::new(&path)))
}

/// The path in what follows a URI's `file://`, decoded. On Windows a drive has
/// a `/` before it that is the URI's, and another machine is a share.
fn named(rest: &str) -> Option<String> {
    let path = unescape(rest.strip_prefix("localhost").unwrap_or(rest))?;
    if !cfg!(windows) {
        return Some(path);
    }
    Some(match path.strip_prefix('/') {
        Some(drive) if drive.as_bytes().get(1) == Some(&b':') => drive.to_string(),
        Some(_) => path,
        None => format!("//{path}"),
    })
}

impl Spec {
    /// Whether looking for this would ask another machine: a share's name on
    /// Windows, which is also how a comment starts.
    pub fn is_share(&self) -> bool {
        cfg!(windows) && (self.text.starts_with("//") || self.text.starts_with("\\\\"))
    }

    /// Every place this path could be, best guess first — and it is only a
    /// list of guesses: nothing here asks the filesystem anything.
    ///
    /// `bases` are the folders the text could be relative to, in the order they
    /// deserve to be tried: the folder of the file the caret is in, then the
    /// roots of the sidebar. An absolute path is itself first, and then — this
    /// is the case that catches `/src/main.rs` in a web project, or a path out
    /// of a build log from another machine — each root with the leading slash
    /// taken off, which is what "absolute to the project" means.
    ///
    /// Bounded by `bases`, which is bounded by the folders the user opened.
    pub fn candidates(&self, bases: &[PathBuf]) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        let mut push = |path: PathBuf| {
            if !out.contains(&path) {
                out.push(path);
            }
        };
        let text = Path::new(&self.text);
        if let Some(rest) = after_home(&self.text) {
            if let Some(home) = home() {
                push(home.join(rest));
            }
            return out;
        }
        // `/x` is not a whole path on Windows, and is spelled from the root as anywhere.
        if text.has_root() {
            push(text.to_path_buf());
            let under = self.text.trim_start_matches('/');
            for base in bases {
                push(base.join(under));
            }
            return out;
        }
        for base in bases {
            push(base.join(text));
        }
        // A bare `foo/bar` in a project that spells its imports from the root
        // is the same shape as one relative to the file, so both are tried and
        // the file's own folder — first in `bases` — wins when both exist.
        out
    }
}

/// The user's folder, as the environment says it: `$HOME` is what the shell
/// that launched us was in, and Windows has another name for it.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// What is after `~/`, or `~\` where that is how a path is written.
fn after_home(text: &str) -> Option<&str> {
    text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\").filter(|_| cfg!(windows)))
}

/// A path somebody typed, `~/` being their own folder as in a shell. `None`
/// for a bare name.
pub fn typed(text: &str) -> Option<PathBuf> {
    match after_home(text).and_then(|rest| Some(home()?.join(rest))) {
        None if !text.contains(['/', '\\']) => None,
        path => Some(path.unwrap_or_else(|| text.into())),
    }
}

/// A path as it is written outside of Windows, which is how addresses, links
/// and questions about paths write it there too.
pub fn slashed(path: &Path) -> std::borrow::Cow<'_, str> {
    let path = path.to_string_lossy();
    if cfg!(windows) { path.replace('\\', "/").into() } else { path }
}

/// A path as a `file://` URI, percent-encoded: file managers, browsers and
/// language servers decode what they are given, so a space arrives encoded.
pub fn file_url(path: &Path) -> String {
    const KEPT: percent_encoding::AsciiSet = percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~')
        .remove(b'/')
        .remove(b':');
    let written = slashed(path);
    // The long form of a Windows name is nothing an address can say.
    let path = match written.strip_prefix("//?/UNC/") {
        Some(share) if cfg!(windows) => format!("//{share}").into(),
        _ => written.strip_prefix("//?/").filter(|_| cfg!(windows)).map_or(written.clone(), |drive| drive.to_string().into()),
    };
    let before = match path.as_ref() {
        // A share: the machine is where a URI has it.
        share if cfg!(windows) && share.starts_with("//") => "file:",
        rooted if rooted.starts_with('/') => "file://",
        // `C:/…`
        _ => "file:///",
    };
    format!("{before}{}", percent_encoding::utf8_percent_encode(&path, &KEPT))
}

/// Extensions that are parts of one thing, each group a ring of parts: a
/// source's companion is its header, a header's its source, and the web's
/// markup, style and script go round in that order.
const COMPANIONS: &[&[&[&str]]] = &[
    &[&["c", "cc", "cpp", "cxx", "m", "mm"], &["h", "hh", "hpp", "hxx"]],
    &[&["html", "htm"], &["css", "scss", "sass", "less"], &["js", "ts", "jsx", "tsx"]],
];

/// What marks a test file beside its source, in the middle of the name.
const TEST_MARKS: &[&str] = &["test", "spec"];

/// The files that go with this one, most likely first: the source of a test,
/// then the next part of its ring, then its tests. Names only; which exist is
/// the filesystem's question.
pub fn companions(path: &Path) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else { return Vec::new() };
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return Vec::new() };
    let Some((base, ext)) = name.rsplit_once('.').filter(|(base, _)| !base.is_empty()) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |file: String| {
        let candidate = dir.join(file);
        if candidate != path && !out.contains(&candidate) {
            out.push(candidate);
        }
    };
    let source = TEST_MARKS.iter().find_map(|mark| {
        base.strip_suffix(&format!(".{mark}"))
            .or_else(|| base.strip_suffix(&format!("_{mark}")))
            .or_else(|| base.strip_prefix(&format!("{mark}_")))
    });
    if let Some(source) = source {
        push(format!("{source}.{ext}"));
        return out;
    }
    let lower = ext.to_ascii_lowercase();
    for group in COMPANIONS {
        let Some(at) = group.iter().position(|part| part.contains(&lower.as_str())) else {
            continue;
        };
        for step in 1..group.len() {
            for other in group[(at + step) % group.len()] {
                push(format!("{base}.{other}"));
            }
        }
    }
    for mark in TEST_MARKS {
        push(format!("{base}.{mark}.{ext}"));
        push(format!("{base}_{mark}.{ext}"));
        push(format!("{mark}_{base}.{ext}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(line: &str, col: usize) -> Option<Spec> {
        spec_at(line, col)
    }
    fn text_at(line: &str, col: usize) -> Option<String> {
        at(line, col).map(|s| s.text)
    }

    /// No line of text is one this cannot be asked about, and what it finds is
    /// in the line, under the place asked about.
    #[test]
    fn any_line_can_be_pointed_at_anywhere() {
        let mut roll = crate::testing::dice(29);
        let bits = [
            "a", "src/", "main.rs", ":", "42", "#L", "%", "%4", "%2", "\"", "'", "`", "<", ">", "(", ")", " ", "é", "\u{1f600}",
            "file://", "https://", "~", "..", "/", "\\", "b/", "@", ",", "$HOME", "localhost", "?", "=",
        ];
        for _ in 0..4000 {
            let line: String = (0..roll(9)).map(|_| bits[roll(bits.len())]).collect();
            let len = line.chars().count();
            let _ = (whole(&line), file_uri(&line), of_uri(&line), unescape(&line), is_url(&line));
            for col in 0..=len + 1 {
                if let Some((start, end, spec)) = span_at(&line, col) {
                    assert!(start <= col.min(len) && col.min(len) <= end && end <= len, "{line:?} at {col}: {start}..{end}");
                    let _ = spec.candidates(&[PathBuf::from("/base")]);
                }
            }
            let _ = companions(Path::new(&line));
        }
    }

    #[cfg(unix)]
    #[test]
    fn any_name_goes_through_a_uri_and_back() {
        let mut roll = crate::testing::dice(31);
        let letters: Vec<char> = "ab %25#?&+\"'\\\n\té\u{1f600}:@~-_.".chars().collect();
        for _ in 0..2000 {
            let name: String = (0..1 + roll(12)).map(|_| letters[roll(letters.len())]).collect();
            let path = PathBuf::from(format!("/{name}/x"));
            assert_eq!(of_uri(&file_url(&path)), Some(path.clone()));
            assert_eq!(crate::app::path_arg(&file_url(&path)), path);
        }
    }

    #[test]
    fn a_path_somebody_typed_is_found_from_their_own_folder() {
        let home = home().unwrap();
        assert_eq!(typed("~/a b/c"), Some(home.join("a b/c")));
        assert_eq!(typed("~\\a"), Some(if cfg!(windows) { home.join("a") } else { "~\\a".into() }));
        assert_eq!(typed("./a"), Some("./a".into()));
        assert_eq!((typed("gopls"), typed("~"), typed("")), (None, None, None));
    }

    /// A drive's letter has a slash before it in a URI, a server may escape its
    /// colon, and a share is a machine.
    #[cfg(windows)]
    #[test]
    fn a_drive_and_a_share_go_through_a_uri_and_back() {
        for (path, uri) in [(r"C:\a b\c.rs", "file:///C:/a%20b/c.rs"), (r"\\nas\x\y.rs", "file://nas/x/y.rs")] {
            assert_eq!(file_url(Path::new(path)), uri);
            assert_eq!(of_uri(uri), Some(PathBuf::from(path)));
        }
        assert_eq!(of_uri("file:///c%3A/a/b.rs"), Some(PathBuf::from(r"C:\a\b.rs")));
        // Names only the long form can say, and paths longer than was allowed.
        let deep = format!(r"C:\{}x.rs", r"a long folder name\".repeat(20));
        for path in [r"\\?\C:\p\aux.rs", r"\\?\UNC\nas\x\dot.", &deep, r"\\wsl$\Ubuntu\home\a.rs"] {
            assert_eq!(of_uri(&file_url(Path::new(path))), Some(PathBuf::from(path)), "{path}");
        }
        assert!(!file_url(Path::new(r"\\?\C:\p\aux.rs")).contains('?') && !file_url(Path::new(r"\\?\C:\p\aux.rs")).contains("%3F"));
        assert_eq!(file_uri("file:///C:/a.rs#L3").map(|s| s.text).as_deref(), Some("C:/a.rs"));
    }

    /// A language server writes its links as URIs, and every part of one — the
    /// scheme, the percent-encoding, the place after the `#` — is spelling,
    /// not name.
    #[test]
    fn a_file_uri_is_a_path_and_a_place_in_it() {
        let spec = file_uri("file:///usr/lib/node_modules/typescript/lib/lib.es5.d.ts#L1234%2C33")
            .expect("a file URI is a path");
        assert_eq!(
            spec,
            Spec {
                text: "/usr/lib/node_modules/typescript/lib/lib.es5.d.ts".into(),
                line: Some(1234),
                col: Some(33),
            }
        );
        // A space is written `%20`, and a URI with nothing after the name is
        // just the file.
        assert_eq!(
            file_uri("file:///home/somebody/my%20notes.md").map(|s| s.text).as_deref(),
            Some("/home/somebody/my notes.md")
        );
        let place = |url: &str| file_uri(url).map(|spec| (spec.text, spec.line, spec.col));
        assert_eq!(place("file:///p/a.json#5,7"), Some(("/p/a.json".into(), Some(5), Some(7))), "a JSON `$ref`");
        assert_eq!(place("file:///p/a.rs#L10-L20"), Some(("/p/a.rs".into(), Some(10), None)));
        assert_eq!(place("file:///p/a.html#top"), Some(("/p/a.html".into(), None, None)), "a section");
        assert_eq!(place("file:///p/c%23.md"), Some(("/p/c#.md".into(), None, None)), "a name with one in it");
        // Everything else stays the desktop's.
        assert_eq!(file_uri("https://example.com/x#L2"), None);
        assert_eq!(file_uri("/plain/path.rs"), None);
    }

    /// The shapes a path actually turns up in, and where the caret is when
    /// somebody asks for it.
    #[test]
    fn a_path_is_found_in_the_shape_the_text_wrote_it() {
        // An import, quoted, with the caret anywhere inside the quotes.
        assert_eq!(
            text_at("import x from './lib/util.js';", 20).as_deref(),
            Some("./lib/util.js")
        );
        // The same import unquoted, in a language that does not quote them.
        assert_eq!(
            text_at("use ../lib/util.js here", 10).as_deref(),
            Some("../lib/util.js")
        );
        // An include: angle brackets are a quote like any other.
        assert_eq!(
            text_at("#include <sys/stat.h>", 15).as_deref(),
            Some("sys/stat.h")
        );
        // A tag is not a *quoted path* — the angle brackets do not make one —
        // so it falls through to the bare run, which is a bare word like any
        // other. `Makefile` and `README` are bare words too, so a guess is
        // right to be made here; it is the filesystem that says no.
        assert_eq!(text_at("<div>text</div>", 2).as_deref(), Some("div"));
        // Absolute, in prose, with the full stop that ended the sentence.
        assert_eq!(
            text_at("It lives in /etc/hosts.", 16).as_deref(),
            Some("/etc/hosts")
        );
        // A caret just past the end of the name still finds it.
        assert_eq!(text_at("src/main.rs", 11).as_deref(), Some("src/main.rs"));
        // Whitespace either side, nothing under the caret.
        assert_eq!(text_at("a   b", 2), None);
        // A bare number is not a file.
        assert_eq!(text_at("line 42 of it", 6), None);
    }

    /// The place inside the file, however the tool that printed it writes one.
    #[test]
    fn the_line_and_column_come_off_the_name() {
        let spec = at("src/main.rs:42:5: expected `;`", 4).unwrap();
        assert_eq!(spec.text, "src/main.rs");
        assert_eq!((spec.line, spec.col), (Some(42), Some(5)));

        let spec = at("see src/main.rs:42", 8).unwrap();
        assert_eq!(spec.text, "src/main.rs");
        assert_eq!((spec.line, spec.col), (Some(42), None));

        let spec = at("blob/main/src/main.rs#L17", 12).unwrap();
        assert_eq!(spec.text, "blob/main/src/main.rs");
        assert_eq!(spec.line, Some(17));

        // A colon that is not a line number stays in the name.
        let spec = at("weird:name.txt", 3).unwrap();
        assert_eq!(spec.text, "weird:name.txt");
        assert_eq!(spec.line, None);
    }

    /// What a link underlines: the name as the reader can see it, the place
    /// inside the file included and the sentence's punctuation left out.
    #[test]
    fn the_span_is_the_name_the_reader_sees() {
        let line = "at src/main.rs:42:5: expected `;`";
        let (from, to, spec) = span_at(line, 6).unwrap();
        assert_eq!(&line[from..to], "src/main.rs:42:5");
        assert_eq!(spec.text, "src/main.rs");

        // Quoted: what is between the quotes, and not the quotes themselves.
        let line = "import x from './lib/util.js';";
        let (from, to, _) = span_at(line, 20).unwrap();
        assert_eq!(&line[from..to], "./lib/util.js");

        // The full stop that ended the sentence is not part of the name.
        let line = "It lives in /etc/hosts.";
        let (from, to, _) = span_at(line, 16).unwrap();
        assert_eq!(&line[from..to], "/etc/hosts");
    }

    /// A URI is unwrapped and unescaped; a web address is left to the browser.
    #[test]
    fn a_uri_is_a_path_and_a_url_is_not() {
        assert_eq!(
            text_at("file:///home/a/My%20Notes.md", 12).as_deref(),
            Some("/home/a/My Notes.md")
        );
        let spec = at("see https://example.com/x here", 10).unwrap();
        assert!(is_url(&spec.text));
        assert_eq!(spec.text, "https://example.com/x");
    }

    /// Where a name might live: beside the file, under a root, and — for one
    /// spelled from the root — under a root with its leading slash dropped.
    #[test]
    fn a_name_is_looked_for_where_it_could_be() {
        let bases = vec![PathBuf::from("/p/src/ui"), PathBuf::from("/p")];
        let spec = Spec { text: "../lib/x.js".into(), line: None, col: None };
        assert_eq!(
            spec.candidates(&bases),
            vec![
                PathBuf::from("/p/src/ui/../lib/x.js"),
                PathBuf::from("/p/../lib/x.js")
            ]
        );
        let spec = Spec { text: "/src/main.rs".into(), line: None, col: None };
        assert_eq!(
            spec.candidates(&bases),
            vec![
                PathBuf::from("/src/main.rs"),
                PathBuf::from("/p/src/ui/src/main.rs"),
                PathBuf::from("/p/src/main.rs"),
            ]
        );
    }

    /// A line of a list is a name as it stands: spaces around it are the
    /// listing's, `:42` is still a place, and a name with a comma or a space
    /// in it survives — which is the whole reason a line is read before the
    /// run inside it.
    #[test]
    fn a_whole_line_is_a_name() {
        assert_eq!(whole("  src/main.rs  ").map(|s| s.text).as_deref(), Some("src/main.rs"));
        assert_eq!(
            whole("src/main.rs:42:5"),
            Some(Spec { text: "src/main.rs".into(), line: Some(42), col: Some(5) })
        );
        assert_eq!(
            whole("notes/one, two.md").map(|s| s.text).as_deref(),
            Some("notes/one, two.md")
        );
        assert_eq!(whole("   ").map(|s| s.text), None);
        // A line of code is not a name — nothing here says so, the filesystem
        // does, which is why the caller has the run inside it to fall back to.
        assert_eq!(
            at("import x from \"./util.js\";", 20).map(|s| s.text).as_deref(),
            Some("./util.js")
        );
    }

    #[test]
    fn a_file_has_companions_in_the_order_they_are_likely() {
        let names = |path: &str| -> Vec<String> {
            companions(Path::new(path))
                .into_iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names("/p/a.c")[..4], ["a.h", "a.hh", "a.hpp", "a.hxx"]);
        assert_eq!(names("/p/a.hpp")[0], "a.c");
        assert_eq!(names("/p/a.html")[..2], ["a.css", "a.scss"]);
        assert!(names("/p/a.css").starts_with(&["a.js".to_string()]));
        // A test goes back to its source and nowhere else.
        assert_eq!(names("/p/a.test.ts"), ["a.ts"]);
        assert_eq!(names("/p/a_test.go"), ["a.go"]);
        assert_eq!(names("/p/test_a.py"), ["a.py"]);
        // A source with no ring still has its tests.
        assert_eq!(names("/p/a.rs")[..2], ["a.test.rs", "a_test.rs"]);
        assert!(names("/p/.bashrc").is_empty());
        assert!(companions(Path::new("/p/a.c")).iter().all(|p| p.parent() == Some(Path::new("/p"))));
    }
}
