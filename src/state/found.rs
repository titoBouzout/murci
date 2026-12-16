//! The tab a find in files answers into, and how edits made in it go back to
//! the files they came from.
//!
//! The layout is Sublime Text's: a file's absolute path on a line of its own,
//! then its lines, each `number: text` for a match and `number  text` for the
//! context around one. The text is the line exactly as it is, indentation and
//! all, because the tab is editable and saving it writes each changed line
//! back to its file. So the tab is a document a person can read *and* a
//! document this module can read back.
//!
//! What the search found is kept beside it ([`Found`]), because writing a line
//! back is a three-way question: what the line said when it was found, what it
//! says in the tab now, and what its file says now. A line whose file moved on
//! in between is a conflict and is left alone, rather than written over a line
//! that is no longer the one the user was looking at.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use ropey::Rope;

use syntect::parsing::{Regex, Region};

use crate::state::needle::{preserving, Needle};

/// How a query matches a line: as written, or as an Oniguruma pattern — the
/// engine Find Files Named and the colourer already use.
///
/// Matched a line at a time, so a pattern never spans two lines: a hit is a
/// line of the tab, and a match across two could be neither shown nor written
/// back as one.
#[derive(Clone, Debug)]
pub enum Pattern {
    Plain(Needle),
    Regex {
        regex: Regex,
        /// What a word ends at, when a match has to be a whole word.
        words: Option<String>,
    },
}

/// One match in a line, in bytes, with the regex's groups when there are any.
struct Hit {
    start: usize,
    end: usize,
    region: Option<Region>,
}

impl Pattern {
    /// `Err` says why a pattern will not compile, for the status line.
    pub fn new(query: &str, regex: bool, case: bool, whole_word: bool, separators: &str) -> Result<Pattern, String> {
        if !regex {
            return Ok(Pattern::Plain(Needle::new(query, case, whole_word, separators)));
        }
        // `(?i)` is how a pattern says capitals do not count, so the box
        // beside the field says it the same way.
        let pattern = match case {
            true => query.to_string(),
            false => format!("(?i){query}"),
        };
        if let Some(error) = Regex::try_compile(&pattern) {
            return Err(error.to_string());
        }
        Ok(Pattern::Regex {
            regex: Regex::new(pattern),
            words: whole_word.then(|| separators.to_string()),
        })
    }

    fn hits(&self, line: &str) -> Vec<Hit> {
        match self {
            Pattern::Plain(needle) => {
                let rope = Rope::from_str(line);
                let width = needle.width();
                needle
                    .find_in(&rope, 0, rope.len_chars(), usize::MAX)
                    .into_iter()
                    .map(|at| Hit {
                        start: rope.char_to_byte(at),
                        end: rope.char_to_byte(at + width),
                        region: None,
                    })
                    .collect()
            }
            Pattern::Regex { regex, words } => {
                let mut hits = Vec::new();
                let mut from = 0;
                let mut region = Region::new();
                // Never empty, so every match moves the search on.
                while from <= line.len() && regex.search(line, from, line.len(), Some(&mut region), false) {
                    let Some((start, end)) = region.pos(0) else { break };
                    let bounded = words.as_ref().is_none_or(|separators| {
                        let before = line[..start].chars().next_back();
                        let after = line[end..].chars().next();
                        let word = |c: Option<char>| c.is_some_and(|c| crate::state::is_word_char(c, separators));
                        !word(before) && !word(after)
                    });
                    if bounded {
                        hits.push(Hit { start, end, region: Some(region.clone()) });
                        from = end;
                    } else {
                        from = start + line[start..].chars().next().map_or(1, char::len_utf8);
                    }
                }
                hits
            }
        }
    }

    /// Every match in `line`, in characters, in order.
    pub fn spans(&self, line: &str) -> Vec<(usize, usize)> {
        let hits = self.hits(line);
        let mut out = Vec::with_capacity(hits.len());
        let (mut byte, mut chars) = (0, 0);
        let mut to_chars = |at: usize| {
            chars += line[byte..at].chars().count();
            byte = at;
            chars
        };
        for hit in hits {
            let start = to_chars(hit.start);
            out.push((start, to_chars(hit.end)));
        }
        out
    }

    /// Every match in a whole file, as the line it is on and the character it
    /// starts at in that line. A plain query is looked for in the rope in one
    /// pass; a regex a line at a time, which is the only way it is matched.
    pub fn in_text(&self, text: &Rope) -> Vec<(usize, usize)> {
        match self {
            Pattern::Plain(needle) => needle
                .find_in(text, 0, text.len_chars(), usize::MAX)
                .into_iter()
                .map(|at| {
                    let line = text.char_to_line(at);
                    (line, at - text.line_to_char(line))
                })
                .collect(),
            Pattern::Regex { .. } => (0..text.len_lines())
                .flat_map(|row| {
                    self.spans(&row_text(text, row)).into_iter().map(move |(start, _)| (row, start))
                })
                .collect(),
        }
    }

    /// What one match becomes: the replacement, with `$1` or `\1` standing for
    /// a group of a regex, and `$0` for the whole match.
    fn expand(&self, line: &str, hit: &Hit, replacement: &str) -> String {
        let Some(region) = &hit.region else {
            return replacement.to_string();
        };
        let mut out = String::with_capacity(replacement.len());
        let mut chars = replacement.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek().and_then(|d| d.to_digit(10))) {
                ('$' | '\\', Some(group)) => {
                    chars.next();
                    if let Some((start, end)) = region.pos(group as usize) {
                        out.push_str(&line[start..end]);
                    }
                }
                _ => out.push(c),
            }
        }
        out
    }
}

/// One line of a file, as the search found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Zero-based, as everything inside the editor counts lines.
    pub line: usize,
    pub text: String,
    /// Where the first match on it starts, in characters; `None` for a line of
    /// context, which holds no match.
    pub col: Option<usize>,
}

/// Every line one file contributes, in order: its matches, and the context
/// around them when context was asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHits {
    pub path: PathBuf,
    pub lines: Vec<Line>,
    /// Matches, not lines: a line can hold several.
    pub matches: usize,
}

/// The question a tab of results answers. Replace All compares it with the
/// row before it rewrites anything, so it never acts on hits for another query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub query: String,
    pub regex: bool,
    pub case: bool,
    pub whole_word: bool,
    pub roots: Vec<PathBuf>,
}

/// One line of the tab that names a line of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Which line of the *tab* it is.
    pub row: usize,
    pub path: PathBuf,
    pub line: usize,
    pub text: String,
    pub matched: bool,
}

/// A line of a file to be rewritten: what it held when it was found, and what
/// it is to hold now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub line: usize,
    pub was: String,
    pub now: String,
}

/// What a search found, kept so that edits in its tab can be written back.
///
/// Owned by the tab's document. The tab's text is what the user wants; this is
/// what the files held, which is a different fact, so they are not two copies
/// of one thing.
#[derive(Clone, Debug)]
pub struct Found {
    pub asked: Asked,
    /// `asked`, compiled: what the tab's matches are marked with, and what
    /// Replace All replaces.
    pub pattern: Pattern,
    files: HashMap<PathBuf, BTreeMap<usize, Line>>,
}

impl Found {
    pub fn new(asked: Asked, pattern: Pattern) -> Found {
        Found { asked, pattern, files: HashMap::new() }
    }

    pub fn add(&mut self, hits: &FileHits) {
        let lines = self.files.entry(hits.path.clone()).or_default();
        for line in &hits.lines {
            lines.insert(line.line, line.clone());
        }
    }

    /// The line as it was found, if the search showed it.
    pub fn line(&self, path: &Path, line: usize) -> Option<&Line> {
        self.files.get(path)?.get(&line)
    }

    /// A line was written: what it holds now is what it was found holding, so
    /// saving the tab again does nothing to it.
    pub fn settle(&mut self, path: &Path, line: usize, now: &str) {
        if let Some(found) = self.files.get_mut(path).and_then(|lines| lines.get_mut(&line)) {
            found.text = now.to_string();
        }
    }

    /// Which lines of which files the tab says something different about.
    ///
    /// `Err` names the rows of the tab that cannot be read back: a line the
    /// search never showed, or one line of a file said twice with two answers.
    /// Nothing is written while any of them stands, since there is no telling
    /// which of the two the user meant.
    pub fn changes(&self, entries: &[Entry]) -> Result<BTreeMap<PathBuf, Vec<Change>>, Vec<usize>> {
        let mut out: BTreeMap<PathBuf, BTreeMap<usize, Change>> = BTreeMap::new();
        let mut said: HashMap<(&Path, usize), &str> = HashMap::new();
        let mut bad = Vec::new();
        for entry in entries {
            let Some(found) = self.line(&entry.path, entry.line) else {
                bad.push(entry.row);
                continue;
            };
            if let Some(before) = said.insert((&entry.path, entry.line), &entry.text)
                && before != entry.text
            {
                bad.push(entry.row);
                continue;
            }
            if found.text != entry.text {
                out.entry(entry.path.clone()).or_default().insert(
                    entry.line,
                    Change { line: entry.line, was: found.text.clone(), now: entry.text.clone() },
                );
            }
        }
        match bad.is_empty() {
            true => Ok(out.into_iter().map(|(path, lines)| (path, lines.into_values().collect())).collect()),
            false => Err(bad),
        }
    }
}

/// The first line of the tab: what is being looked for, and where.
pub fn head(query: &str, scope: &str) -> String {
    format!("Searching for \"{query}\" in {scope}\n")
}

/// One file's lines, as they are appended to the tab: a blank line, the path,
/// then a line each. Lines that skip a stretch of the file are separated by
/// `..` when there is context, so two runs of context do not read as one.
pub fn block(hits: &FileHits, context: bool) -> String {
    let last = hits.lines.last().map_or(1, |l| l.line + 1);
    let width = last.to_string().len().max(4);
    let mut out = format!("\n{}:\n", hits.path.display());
    let mut previous: Option<usize> = None;
    for line in &hits.lines {
        if context && previous.is_some_and(|p| p + 1 < line.line) {
            out.push_str(&format!(" {:>width$}\n", ".."));
        }
        let mark = match line.col {
            Some(_) => ':',
            None => ' ',
        };
        out.push_str(&format!(" {:>width$}{mark} {}\n", line.line + 1, line.text));
        previous = Some(line.line);
    }
    out
}

/// The last line of the tab, once the walk is over.
pub fn foot(matches: usize, files: usize) -> String {
    let plural = |n: usize, one: &str, many: &str| match n {
        1 => format!("1 {one}"),
        n => format!("{n} {many}"),
    };
    format!("\n{} in {}\n", plural(matches, "match", "matches"), plural(files, "file", "files"))
}

/// A line of the tab that names a file: the path, then a colon.
fn header(line: &str) -> Option<PathBuf> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let path = Path::new(line.strip_suffix(':')?);
    path.is_absolute().then(|| path.to_path_buf())
}

/// A line of the tab that names a line of a file: indented, a number, then
/// `: ` for a match or two spaces for context. Returns the zero-based line,
/// the text, and whether it was a match.
///
/// A line whose text is empty may have lost its trailing space to a
/// formatter or a hand, so `12:` and a bare `12` read as empty text too.
fn numbered(line: &str) -> Option<(usize, &str, bool)> {
    let rest = line.trim_start_matches(' ');
    if rest.len() == line.len() {
        return None;
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let number: usize = rest[..digits].parse().ok()?;
    let line = number.checked_sub(1)?;
    let after = &rest[digits..];
    if let Some(text) = after.strip_prefix(": ") {
        return Some((line, text, true));
    }
    if let Some(text) = after.strip_prefix("  ") {
        return Some((line, text, false));
    }
    match after {
        ":" => Some((line, "", true)),
        "" | " " => Some((line, "", false)),
        _ => None,
    }
}

/// The `..` between two stretches of one file.
fn gap(line: &str) -> bool {
    line.starts_with(' ') && line.trim() == ".."
}

/// Where a line of the rope is, in characters, without its terminator — any
/// of the breaks the rope counts lines by, so a row here is a line there.
pub fn content_range(text: &Rope, row: usize) -> (usize, usize) {
    let start = text.line_to_char(row);
    let mut end = start + text.line(row).len_chars();
    while end > start
        && matches!(
            text.char(end - 1),
            '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    {
        end -= 1;
    }
    (start, end)
}

/// One line of the rope, without its terminator.
pub fn row_text(text: &Rope, row: usize) -> String {
    let (start, end) = content_range(text, row);
    text.slice(start..end).chars().collect()
}

/// Read the tab back: every line that names a line of a file.
///
/// `Err` names the rows inside a file's block that are neither a line of it
/// nor a separator: a line break typed into a result, most likely, which would
/// otherwise lose what is after it. Lines outside any block — the first line,
/// the count at the end — are not results and are passed over.
///
/// The whole tab, which is what saving it means; it is only asked on a save.
pub fn parse(text: &Rope) -> Result<Vec<Entry>, Vec<usize>> {
    let mut entries = Vec::new();
    let mut bad = Vec::new();
    let mut path: Option<PathBuf> = None;
    for row in 0..text.len_lines() {
        let line = row_text(text, row);
        if line.trim().is_empty() {
            path = None;
            continue;
        }
        if let Some(named) = header(&line) {
            path = Some(named);
            continue;
        }
        let Some(file) = path.as_ref() else {
            continue;
        };
        if gap(&line) {
            continue;
        }
        match numbered(&line) {
            Some((number, text, matched)) => entries.push(Entry {
                row,
                path: file.clone(),
                line: number,
                text: text.to_string(),
                matched,
            }),
            None => bad.push(row),
        }
    }
    match bad.is_empty() {
        true => Ok(entries),
        false => Err(bad),
    }
}

/// The file and line a row of the tab points at, found by walking up to the
/// path of the block it is in. Bounded by that one block.
pub fn location(text: &Rope, row: usize) -> Option<(PathBuf, usize)> {
    if row >= text.len_lines() {
        return None;
    }
    let (line, _, _) = numbered(&row_text(text, row))?;
    for above in (0..row).rev() {
        let line_text = row_text(text, above);
        if line_text.trim().is_empty() {
            return None;
        }
        if let Some(path) = header(&line_text) {
            return Some((path, line));
        }
    }
    None
}

/// `text` with every match of `pattern` replaced, or `None` when nothing in it
/// matches. Per line of the tab, which is what Replace All rewrites before the
/// tab is written back.
pub fn replaced(text: &str, pattern: &Pattern, replacement: &str, preserve: bool) -> Option<String> {
    let hits = pattern.hits(text);
    if hits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for hit in &hits {
        out.push_str(&text[from..hit.start]);
        let becomes = pattern.expand(text, hit, replacement);
        match preserve {
            true => out.push_str(&preserving(&text[hit.start..hit.end], &becomes)),
            false => out.push_str(&becomes),
        }
        from = hit.end;
    }
    out.push_str(&text[from..]);
    Some(out)
}

/// Where the text of a result line starts, in characters from the start of
/// the row, read off its first few characters only: a row of the tab can be a
/// minified file's whole line.
pub fn text_start(text: &Rope, row: usize) -> Option<usize> {
    let start = text.line_to_char(row);
    let end = start + text.line(row).len_chars();
    let mut chars = text.chars_at(start).take(end - start).enumerate().peekable();
    let mut spaces = 0;
    while chars.next_if(|(_, c)| *c == ' ').is_some() {
        spaces += 1;
    }
    let mut digits = 0;
    while chars.next_if(|(_, c)| c.is_ascii_digit()).is_some() {
        digits += 1;
    }
    if spaces == 0 || digits == 0 {
        return None;
    }
    match (chars.next(), chars.next()) {
        (Some((_, ':' | ' ')), Some((at, ' '))) => Some(at + 1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits() -> FileHits {
        FileHits {
            path: PathBuf::from("/p/src/main.rs"),
            lines: vec![
                Line { line: 40, text: "fn main() {".into(), col: None },
                Line { line: 41, text: "    let needle = 1;".into(), col: Some(8) },
                Line { line: 99, text: "needle".into(), col: Some(0) },
            ],
            matches: 2,
        }
    }

    /// What is written is what is read back, indentation and all, and the
    /// lines around the blocks are not results.
    #[test]
    fn the_tab_reads_back_as_it_was_written() {
        let text = format!(
            "{}{}{}",
            head("needle", "p"),
            block(&hits(), true),
            foot(2, 1)
        );
        assert!(text.contains("/p/src/main.rs:\n   41  fn main() {\n   42:     let needle = 1;\n   ..\n  100: needle\n"), "{text}");
        let entries = parse(&Rope::from_str(&text)).unwrap();
        let read: Vec<(usize, &str, bool)> =
            entries.iter().map(|e| (e.line, e.text.as_str(), e.matched)).collect();
        assert_eq!(
            read,
            [(40, "fn main() {", false), (41, "    let needle = 1;", true), (99, "needle", true)]
        );
        assert!(entries.iter().all(|e| e.path == Path::new("/p/src/main.rs")));
    }

    /// A line break typed into a result would cut it in two, and the second
    /// half has nowhere to go: the tab is refused, not half written.
    #[test]
    fn a_line_broken_in_two_is_refused() {
        let text = format!("{}{}", head("needle", "p"), block(&hits(), false))
            .replace("let needle", "let\nneedle");
        let bad = parse(&Rope::from_str(&text)).unwrap_err();
        assert_eq!(bad.len(), 1);
    }

    /// Only lines that differ from what was found are changes, and a line the
    /// search never showed is refused rather than written somewhere.
    #[test]
    fn a_change_is_what_differs_from_what_was_found() {
        let mut found = Found::new(
            Asked { query: "needle".into(), regex: false, case: false, whole_word: false, roots: Vec::new() },
            Pattern::new("needle", false, false, false, " ").unwrap(),
        );
        found.add(&hits());
        let text = format!("{}{}", head("needle", "p"), block(&hits(), false))
            .replace("let needle = 1", "let pin = 1");
        let entries = parse(&Rope::from_str(&text)).unwrap();
        let changes = found.changes(&entries).unwrap();
        assert_eq!(
            changes[Path::new("/p/src/main.rs")],
            [Change { line: 41, was: "    let needle = 1;".into(), now: "    let pin = 1;".into() }]
        );

        found.settle(Path::new("/p/src/main.rs"), 41, "    let pin = 1;");
        assert!(found.changes(&entries).unwrap().is_empty(), "saving twice writes nothing");

        let typed = text.replace("  100: needle", "  555: needle");
        let entries = parse(&Rope::from_str(&typed)).unwrap();
        assert!(found.changes(&entries).is_err());
    }

    /// A row points at its file by the path above it, and only inside the
    /// block it is in.
    #[test]
    fn a_row_knows_its_file() {
        let text = Rope::from_str(&format!("{}{}", head("needle", "p"), block(&hits(), false)));
        assert_eq!(location(&text, 3), Some((PathBuf::from("/p/src/main.rs"), 40)));
        assert_eq!(location(&text, 4), Some((PathBuf::from("/p/src/main.rs"), 41)));
        assert_eq!(location(&text, 0), None, "the first line is not a result");
    }

    #[test]
    fn a_replacement_keeps_the_rest_of_the_line() {
        let plain = Pattern::new("needle", false, false, false, " ").unwrap();
        assert_eq!(
            replaced("Needle and needle", &plain, "pin", true).as_deref(),
            Some("Pin and pin")
        );
        assert_eq!(replaced("nothing", &plain, "pin", false), None);
    }

    /// A regex matches with its own groups, and a replacement names them as
    /// `$1` or `\1`; spans are characters, whatever the bytes are.
    #[test]
    fn a_regex_matches_and_replaces_with_its_groups() {
        let regex = Pattern::new(r"(\w+)=(\d+)", true, true, false, " ").unwrap();
        assert_eq!(regex.spans("é a=1 b=22"), [(2, 5), (6, 10)]);
        assert_eq!(
            replaced("a=1 b=22", &regex, "$2=\\1", false).as_deref(),
            Some("1=a 22=b")
        );
        let words = Pattern::new("ne+dle", true, false, true, " ").unwrap();
        assert_eq!(words.spans("NEEDLE needles needle"), [(0, 6), (15, 21)]);
        assert!(Pattern::new("(", true, true, false, " ").is_err());
    }

    #[test]
    fn the_text_of_a_result_starts_after_its_number() {
        let text = Rope::from_str("/p/a.rs:\n   42:     x\n   41  y\nfooter\n");
        assert_eq!(text_start(&text, 1), Some(7));
        assert_eq!(text_start(&text, 2), Some(7));
        assert_eq!(text_start(&text, 0), None);
        assert_eq!(text_start(&text, 3), None);
    }

    #[test]
    fn an_empty_line_survives_losing_its_space() {
        assert_eq!(numbered("   12:"), Some((11, "", true)));
        assert_eq!(numbered("   12"), Some((11, "", false)));
        assert_eq!(numbered("   12:  x"), Some((11, " x", true)));
        assert_eq!(numbered("12: x"), None, "a result is indented");
    }
}
