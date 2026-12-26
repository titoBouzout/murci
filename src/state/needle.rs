//! What is being looked for, and how a match is decided.
//!
//! One place, because there are four things asking: the row under the tab bar,
//! the chord that steps to the next occurrence without opening anything, the
//! gesture that puts a caret on every occurrence, and the worker that finds
//! every match in the file so the minimap can mark them. If any two of them
//! decided "is this a match" separately they would disagree — about a capital,
//! about what a word ends at — and the marks in the rail would be about a
//! different question from the one the caret is answering.
//!
//! Matching is by character and not by byte: a rope is characters, the offsets
//! everything here holds are characters, and a needle typed in one alphabet
//! must not match half a glyph in another.
//!
//! Cost is one pass over the span asked about, most of it a scan for a byte —
//! nothing is built for the whole document, and `limit` is what a
//! caller uses to say it only wants the next one, which is the difference
//! between a chord costing the distance to the hit and costing the file.

use std::sync::LazyLock;

use ropey::Rope;
use syntect::parsing::{Regex, Region};

/// What the row over a document is asking, whole: two answers that differ in
/// any of these are answers to different questions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case: bool,
    pub whole_word: bool,
    pub regex: bool,
    /// The only places it is asked of, in order and disjoint; `None` is the
    /// whole document.
    pub within: Option<Ranges>,
}

/// Stretches of a document, in characters.
pub type Ranges = std::sync::Arc<[(usize, usize)]>;

impl Query {
    /// The matcher this asks for; `Err` says why a pattern will not compile.
    pub fn pattern(&self, separators: &str) -> Result<Pattern, String> {
        Pattern::new(&self.text, self.regex, self.case, self.whole_word, separators)
    }

    /// The same, with the places it is asked of.
    pub fn search(&self, separators: &str) -> Result<Search, String> {
        Ok(Search { pattern: self.pattern(separators)?, within: self.within.clone() })
    }
}

/// A query, folded and asked once about how it matches.
///
/// Built where the question is asked and thrown away with it: it holds the
/// needle's characters and nothing about the text it will be looked for in.
#[derive(Clone, Debug)]
pub struct Needle {
    /// The characters to match, lowercased when capitals do not have to
    /// agree — so the fold is paid once here rather than per character of the
    /// document.
    chars: Vec<char>,
    starts: Starts,
    /// Whether the capitals in the query have to be the capitals in the text.
    case: bool,
    /// Whether a match has to have a non-word character on both sides of it.
    whole_word: bool,
    /// What counts as a break between words, from `word_separators`. Owned,
    /// because a needle outlives the frame it was built in when a worker is
    /// the one asking.
    separators: String,
}

impl Needle {
    pub fn new(query: &str, case: bool, whole_word: bool, separators: &str) -> Needle {
        // Folded as the text is, a character to a character, so the needle
        // stays as wide as what it matches.
        let chars: Vec<char> = query.chars().map(|c| folded(c, case)).collect();
        Needle {
            starts: chars.first().map_or(Starts::Anywhere, |first| Starts::of(*first, case)),
            chars,
            case,
            whole_word,
            separators: separators.to_string(),
        }
    }

    /// The needle taken from a stretch of the text itself — what "find what is
    /// under the cursor" is looking for.
    pub fn of(text: &Rope, start: usize, end: usize, case: bool, whole_word: bool, separators: &str) -> Needle {
        let query: String = text.slice(start.min(end)..end.max(start)).chars().collect();
        Needle::new(&query, case, whole_word, separators)
    }

    /// Characters one match is wide.
    ///
    /// The needle's own length, which is the match's length only because
    /// nothing here is a pattern: a match is the query, so the two are the
    /// same number. It is folded, so this is the folded length — which is why
    /// the fold above must not change how many characters there are.
    pub fn width(&self) -> usize {
        self.chars.len()
    }

    /// Whether `start..end` in `text` has a break on both sides of it, which is
    /// what "whole word" means without a pattern language to say `\b` in.
    pub fn bounded(&self, text: &Rope, start: usize, end: usize) -> bool {
        let before = text.chars_at(start).prev();
        let after = text.chars_at(end).next();
        !before.is_some_and(|c| self.is_word_char(c)) && !after.is_some_and(|c| self.is_word_char(c))
    }

    /// What counts as being *inside* a word, which is
    /// [`super::is_word_char`]'s answer with this needle's separators.
    fn is_word_char(&self, c: char) -> bool {
        super::is_word_char(c, &self.separators)
    }

    /// Where this occurs inside `start..end`, in document order, at most
    /// `limit` of them. See [`Needle::scan`] for the walk and for what counts
    /// as a match; `limit` is the whole difference between the cost of a chord
    /// and the cost of a file.
    pub fn find_in(&self, text: &Rope, start: usize, end: usize, limit: usize) -> Vec<usize> {
        self.find_while(text, start, end, limit, &|| true)
    }

    /// [`Needle::find_in`], given up on once `go` says so.
    fn find_while(&self, text: &Rope, start: usize, end: usize, limit: usize, go: &impl Fn() -> bool) -> Vec<usize> {
        let mut found = Vec::new();
        if limit == 0 {
            return found;
        }
        self.scan(text, start, end, go, |at| {
            found.push(at);
            found.len() < limit
        });
        found
    }

    /// The last occurrence wholly inside `start..end`: a piece of the text at a
    /// time from its end, each longer than the last, so it costs the distance
    /// to the match. A needle that can overlap itself may line up otherwise
    /// than a walk from the top, as in [`Needle::next`].
    pub fn last_in(&self, text: &Rope, start: usize, end: usize) -> Option<usize> {
        let mut to = end.min(text.len_chars());
        let mut length = BACKWARDS;
        loop {
            let from = to.saturating_sub(length).max(start);
            let mut last = None;
            self.scan(text, from, to, &|| true, |at| {
                last = Some(at);
                true
            });
            if last.is_some() || from <= start {
                return last;
            }
            // One that starts before `from` can end past it.
            to = (from + self.chars.len() - 1).min(to);
            length = length.saturating_mul(2).max(self.chars.len() * 2);
        }
    }

    /// The one walk, with every match handed to `take` in document order.
    /// `take` says whether to keep going, which is what gives a chord the
    /// right to stop at the first hit and cost the distance to it.
    ///
    /// **Matches do not overlap**, which is what every find in every editor
    /// means by a match and what the rest of this program needs to be true:
    /// each one becomes a caret, and carets that *share text* are merged —
    /// they have to be, since typing through the same character twice is
    /// never what was meant. So overlapping hits become one fat selection
    /// with a replacement each and all but the first thrown away, silently,
    /// while the count reports the length of the list. `aa` occurs twice in
    /// `aaaa` and not three times.
    ///
    /// (Carets that share only a *boundary* are a separate question and are
    /// left alone (`overlapping`, in `state/tab.rs`), which is what lets the two
    /// matches in `aaaa` stay two.)
    ///
    /// `go` is asked once a piece of the rope, and ends the walk with `false`.
    fn scan(&self, text: &Rope, start: usize, end: usize, go: &impl Fn() -> bool, mut take: impl FnMut(usize) -> bool) {
        let end = end.min(text.len_chars());
        if self.chars.is_empty() || end.saturating_sub(start) < self.chars.len() {
            return;
        }
        let (chunks, _, first, _) = text.chunks_at_char(start);
        let mut chunks = chunks.take_while(move |_| go()).peekable();
        let skipped = chunks.peek().map_or(0, |chunk| byte_of(chunk, start - first));
        self.scan_chunks(chunks, skipped, start, end, |at| {
            let taken = !self.whole_word || self.bounded(text, at, at + self.chars.len());
            taken.then(|| take(at))
        });
    }

    /// Whether this occurs in a text at all, with no rope made of it: what a
    /// search asks of every file, and nearly every answer is no.
    pub fn is_in(&self, text: &str) -> bool {
        let mut found = false;
        // A match that may not be a whole word is worth making a rope for.
        self.scan_chunks(std::iter::once(text), 0, 0, usize::MAX, |_| {
            found = true;
            Some(false)
        });
        found
    }

    /// The walk itself, over text in pieces: `skipped` bytes into the first of
    /// them is character `at`. `take` answers `None` for a place that is not a
    /// match after all, and otherwise whether to go on.
    ///
    /// The bytes a match can start with are looked for many at a time, and
    /// only what stands there is compared a character at a time.
    fn scan_chunks<'t>(
        &self,
        mut chunks: impl Iterator<Item = &'t str> + Clone,
        skipped: usize,
        mut at: usize,
        end: usize,
        mut take: impl FnMut(usize) -> Option<bool>,
    ) {
        let width = self.chars.len();
        let Some(&first) = self.chars.first() else { return };
        let starts = self.starts;
        // Where the last match taken ends: nothing starts before it.
        let mut free = at;
        let mut from = skipped;
        while let Some(chunk) = chunks.next() {
            let bytes = chunk.as_bytes();
            // `at` is the character at byte `counted`.
            let mut counted = from;
            while from < bytes.len() {
                let found = match starts {
                    Starts::Bytes(a, b, c) => memchr::memchr3(a, b, c, &bytes[from..]),
                    Starts::Anywhere => Some(0),
                };
                let Some(found) = found else { break };
                let here = from + found;
                let rest = &chunk[here..];
                let Some(c) = rest.chars().next() else { break };
                from = here + c.len_utf8();
                if self.fold(c) != first {
                    continue;
                }
                at += chunk[counted..here].chars().count();
                counted = here;
                if at.saturating_add(width) > end {
                    return;
                }
                if at < free || !self.starts_at(rest, &chunks) {
                    continue;
                }
                match take(at) {
                    None => {}
                    Some(true) => free = at + width,
                    Some(false) => return,
                }
            }
            at += chunk[counted..].chars().count();
            if at >= end {
                return;
            }
            from = 0;
        }
    }

    /// Whether the needle is what `rest` and the pieces after it start with.
    fn starts_at<'t>(&self, rest: &str, after: &(impl Iterator<Item = &'t str> + Clone)) -> bool {
        let mut wanted = self.chars.iter();
        for c in rest.chars() {
            match wanted.next() {
                Some(w) if self.fold(c) == *w => {}
                Some(_) => return false,
                None => return true,
            }
        }
        if wanted.as_slice().is_empty() {
            return true;
        }
        let mut more = after.clone().flat_map(str::chars);
        wanted.all(|w| more.next().is_some_and(|c| self.fold(c) == *w))
    }

    /// Folded the same way the needle was, one character at a time.
    fn fold(&self, c: char) -> char {
        folded(c, self.case)
    }

    /// The first occurrence at or after `from`, wrapping past the end of the
    /// file back to the beginning — the search a "next occurrence" chord does.
    ///
    /// Aligned to `from`, not to the start of the file, because that is what
    /// makes a chord cost the distance to the hit rather than the length of
    /// everything above it. For every needle that cannot overlap itself — which
    /// is every word anybody searches for — the two are the same set. For one
    /// that can, a caret parked *inside* a match can step to a place the mark
    /// list does not have (`aa` in `aaaa` from offset 1 goes to 1, while the
    /// list says 0 and 2). It corrects itself on that one step: from a match's
    /// own start or end the walk lines up with the walk from zero again.
    pub fn next(&self, text: &Rope, from: usize) -> Option<usize> {
        let len = text.len_chars();
        self.find_in(text, from, len, 1).first().copied().or_else(|| {
            self.find_in(text, 0, (from + self.chars.len()).min(len), 1).first().copied()
        })
    }
}

/// A character as it is compared: itself when capitals count, and otherwise
/// the first of what it lowers to.
fn folded(c: char, case: bool) -> char {
    match case {
        true => c,
        false if c.is_ascii() => c.to_ascii_lowercase(),
        false => c.to_lowercase().next().unwrap_or(c),
    }
}

/// How much text a look backwards reads first, in characters.
const BACKWARDS: usize = 64 * 1024;

/// Where the characters that fold to another have ended.
const NONE_FOLD: char = '\u{1f000}';

/// The characters beyond ASCII that fold to another, as what they fold to and
/// what they are.
static FOLDING: LazyLock<Vec<(char, char)>> = LazyLock::new(|| {
    ('\u{80}'..NONE_FOLD).map(|c| (folded(c, false), c)).filter(|(to, c)| to != c).collect()
});

/// Where a match may start, by its first byte.
#[derive(Clone, Copy, Debug)]
enum Starts {
    Bytes(u8, u8, u8),
    Anywhere,
}

impl Starts {
    /// The bytes a character folding to `first` can begin with.
    fn of(first: char, case: bool) -> Starts {
        let lead = |c: char| c.encode_utf8(&mut [0; 4]).as_bytes()[0];
        let mut leads = vec![lead(first)];
        if !case {
            leads.push(lead(first.to_ascii_uppercase()));
            leads.extend(FOLDING.iter().filter(|(to, _)| *to == first).map(|(_, c)| lead(*c)));
        }
        leads.sort_unstable();
        leads.dedup();
        match leads[..] {
            [a] => Starts::Bytes(a, a, a),
            [a, b] => Starts::Bytes(a, b, b),
            [a, b, c] => Starts::Bytes(a, b, c),
            _ => Starts::Anywhere,
        }
    }
}

/// The byte that character `at` of `text` starts at, or its end.
fn byte_of(text: &str, at: usize) -> usize {
    text.char_indices().nth(at).map_or(text.len(), |(byte, _)| byte)
}

/// The replacement, wearing the capitals of the text it is replacing.
///
/// What "preserve case" means, and it is deliberately three rules and no more:
/// a match written in lower case, in capitals, or with a capital at the front
/// is a word somebody wrote that way on purpose, and anything else — `iOS`,
/// `XMLHttp`, `foo_Bar` — is a shape this cannot guess at and must not
/// invent, so the replacement goes in exactly as it was typed.
///
/// The letters are what is read: a match of `_` or `42` has no case to keep,
/// and asking about it would make every non-word replacement lower case.
pub fn preserving(was: &str, replacement: &str) -> String {
    let mut letters = was.chars().filter(|c| c.is_alphabetic()).peekable();
    let first_upper = letters.peek().is_some_and(|c| c.is_uppercase());
    let mut any = false;
    let mut all_upper = true;
    let mut rest_lower = true;
    for (index, c) in was.chars().filter(|c| c.is_alphabetic()).enumerate() {
        any = true;
        all_upper &= c.is_uppercase();
        if index > 0 {
            rest_lower &= c.is_lowercase();
        }
    }
    if !any {
        return replacement.to_string();
    }
    if all_upper {
        return replacement.to_uppercase();
    }
    if !first_upper && rest_lower {
        return replacement.to_lowercase();
    }
    if first_upper && rest_lower {
        // A capital at the front and nothing else: put one at the front of the
        // replacement and leave the rest of it as it was typed, so `Foo` →
        // `Bar` and `Foo` → `BarBaz` keeps the hump in the middle.
        let mut out = String::with_capacity(replacement.len());
        let mut chars = replacement.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
        }
        out.push_str(chars.as_str());
        return out;
    }
    replacement.to_string()
}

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
        let mut hits = Vec::new();
        self.walk(line, 0, |start, end, region| {
            hits.push(Hit { start, end, region: region.cloned() });
            true
        });
        hits
    }

    /// Every match in a line from byte `from` on, in bytes and in order, with a
    /// regex's groups, until `take` says it has enough.
    fn walk(&self, line: &str, mut from: usize, mut take: impl FnMut(usize, usize, Option<&Region>) -> bool) {
        match self {
            Pattern::Plain(needle) => {
                let rope = Rope::from_str(line);
                let width = needle.width();
                needle.scan(&rope, rope.byte_to_char(from), rope.len_chars(), &|| true, |at| {
                    take(rope.char_to_byte(at), rope.char_to_byte(at + width), None)
                });
            }
            Pattern::Regex { regex, words } => {
                let mut region = Region::new();
                while from <= line.len() && regex.search(line, from, line.len(), Some(&mut region), false) {
                    let Some((start, end)) = region.pos(0) else { break };
                    // An empty match is no match — `a*` matches nothing
                    // everywhere — and the search steps past it, or it would
                    // find the same nothing for ever.
                    if end == start {
                        from = start + line[start..].chars().next().map_or(1, char::len_utf8);
                        continue;
                    }
                    let bounded = words.as_ref().is_none_or(|separators| {
                        let before = line[..start].chars().next_back();
                        let after = line[end..].chars().next();
                        let word = |c: Option<char>| c.is_some_and(|c| crate::state::is_word_char(c, separators));
                        !word(before) && !word(after)
                    });
                    if bounded {
                        if !take(start, end, Some(&region)) {
                            return;
                        }
                        from = end;
                    } else {
                        from = start + line[start..].chars().next().map_or(1, char::len_utf8);
                    }
                }
            }
        }
    }

    /// Whether any line of a text may match, before anything is built of it.
    pub fn is_in(&self, text: &str) -> bool {
        match self {
            Pattern::Plain(needle) => needle.is_in(text),
            Pattern::Regex { .. } => text.split(['\n', '\r']).any(|line| {
                let mut found = false;
                self.walk(line, 0, |_, _, _| {
                    found = true;
                    false
                });
                found
            }),
        }
    }

    /// Every match in `line`, in characters, in order.
    pub fn spans(&self, line: &str) -> Vec<(usize, usize)> {
        self.spans_from(line, 0)
    }

    /// Those from character `from` on: what is before it is still what `^`, a
    /// word's edge and a look behind see.
    pub fn spans_from(&self, line: &str, from: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        self.walk_chars(line, byte_of(line, from), |start, end| {
            out.push((start, end));
            true
        });
        out
    }

    /// [`Pattern::walk`], in characters.
    fn walk_chars(&self, line: &str, from: usize, mut take: impl FnMut(usize, usize) -> bool) {
        let (mut byte, mut chars) = (0, 0);
        let mut to_chars = |at: usize| {
            chars += line[byte..at].chars().count();
            byte = at;
            chars
        };
        self.walk(line, from, |start, end, _| {
            let start = to_chars(start);
            take(start, to_chars(end))
        });
    }

    /// Every match in a whole file, as the line it is on and the character it
    /// starts at in that line. A plain query is looked for in the rope in one
    /// pass; a regex a line at a time, which is the only way it is matched.
    pub fn in_text(&self, text: &Rope) -> Vec<(usize, usize)> {
        self.find_in(text, 0, text.len_chars(), usize::MAX)
            .into_iter()
            .map(|(at, _)| {
                let line = text.char_to_line(at);
                (line, at - text.line_to_char(line))
            })
            .collect()
    }

    /// What is typed in the replacement box, read once. For a regex `$1` or
    /// `\1` is a group, `${12}` and `${name}` too, `$0` the whole match, `\n` a
    /// line break, `\t` a tab, and `$$`, `\$` and `\\` the sign itself. Text
    /// is only text.
    pub fn replacement(&self, typed: &str, preserve: bool) -> Replacement {
        let Pattern::Regex { regex, .. } = self else {
            return Replacement { pieces: vec![Piece::Text(typed.to_string())], preserve };
        };
        // The names of the groups, by number; only some replacements ask.
        let names = std::cell::LazyCell::new(|| {
            let compiled = ferroni::Regex::builder(regex.regex_str()).capture_group(true).build();
            compiled.map_or_else(|_| Vec::new(), |r| r.capture_names().map(|n| n.map(str::to_string)).collect::<Vec<_>>())
        });
        let mut pieces = Vec::new();
        let mut text = String::new();
        let mut rest = typed;
        while let Some(c) = rest.chars().next() {
            let after = &rest[c.len_utf8()..];
            let next = after.chars().next();
            let groups = match (c, next) {
                ('$' | '\\', Some(digit)) if digit.is_ascii_digit() => {
                    // As many digits as still name a group.
                    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
                    let long = (2..=digits).rev().find_map(|n| {
                        let group = after[..n].parse().ok()?;
                        (group < names.len()).then_some((group, n))
                    });
                    let (group, n) = long.unwrap_or((digit as usize - '0' as usize, 1));
                    Some((vec![group], &after[n..]))
                }
                ('$', Some('{')) => after[1..].split_once('}').and_then(|(name, after)| {
                    let groups: Vec<usize> = match name.parse() {
                        Ok(group) => vec![group],
                        Err(_) => (0..names.len()).filter(|&at| names[at].as_deref() == Some(name)).collect(),
                    };
                    // A name no group has is text: `${x}` is a template's too.
                    (!groups.is_empty()).then_some((groups, after))
                }),
                _ => None,
            };
            if let Some((groups, after)) = groups {
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Group(groups));
                rest = after;
                continue;
            }
            let (put, taken) = match (c, next) {
                // Both halves of a break are one: the text says which it uses.
                ('\\', Some('r')) if after.starts_with("r\\n") => ('\n', 3),
                ('\\', Some('n')) => ('\n', 1),
                ('\\', Some('t')) => ('\t', 1),
                ('\\', Some(sign @ ('\\' | '$'))) | ('$', Some(sign @ '$')) => (sign, 1),
                _ => (c, 0),
            };
            text.push(put);
            rest = &after[taken..];
        }
        if !text.is_empty() {
            pieces.push(Piece::Text(text));
        }
        Replacement { pieces, preserve }
    }
}

/// What a match becomes, as [`Pattern::replacement`] read it.
pub struct Replacement {
    pieces: Vec<Piece>,
    /// Wearing the capitals of what it replaces.
    preserve: bool,
}

enum Piece {
    Text(String),
    /// What one of these groups matched: several can have one name.
    Group(Vec<usize>),
}

impl Replacement {
    fn of(&self, line: &str, hit: &Hit) -> String {
        let mut out = String::new();
        for piece in &self.pieces {
            match piece {
                Piece::Text(text) => out.push_str(text),
                Piece::Group(groups) => {
                    let matched = |group: &usize| hit.region.as_ref()?.pos(*group);
                    if let Some((start, end)) = groups.iter().rev().find_map(matched) {
                        out.push_str(&line[start..end]);
                    }
                }
            }
        }
        match self.preserve {
            true => preserving(&line[hit.start..hit.end], &out),
            false => out,
        }
    }
}

/// `text` with every match of `pattern` replaced, or `None` when nothing in it
/// matches. Per line of the tab, which is what Replace All rewrites before the
/// tab is written back.
pub fn replaced(text: &str, pattern: &Pattern, replacement: &Replacement) -> Option<String> {
    let hits = pattern.hits(text);
    if hits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for hit in &hits {
        out.push_str(&text[from..hit.start]);
        out.push_str(&replacement.of(text, hit));
        from = hit.end;
    }
    out.push_str(&text[from..]);
    Some(out)
}


/// Where a line of the rope is, in characters, without its terminator — any
/// of the breaks the rope counts lines by, so a row here is a line there.
pub fn content_range(text: &Rope, row: usize) -> (usize, usize) {
    let start = text.line_to_char(row);
    (start, start + super::document::content_len(text.line(row)))
}

/// Every line from the one starting at character `from` on, with its break,
/// until `take` says it has enough. Read off the pieces of the rope, which
/// costs far less than asking the rope for each line.
fn each_line(text: &Rope, from: usize, mut take: impl FnMut(&str) -> bool) {
    let (chunks, _, first, _) = text.chunks_at_char(from);
    let mut skipped = from - first;
    // A line begun in the pieces before this one.
    let mut held = String::new();
    for chunk in chunks {
        let mut rest = &chunk[byte_of(chunk, std::mem::take(&mut skipped))..];
        // The rope keeps both halves of a `\r\n` in one piece.
        while let Some(at) = memchr::memchr2(b'\n', b'\r', rest.as_bytes()) {
            let ends = at + if rest[at..].starts_with("\r\n") { 2 } else { 1 };
            let (line, after) = rest.split_at(ends);
            rest = after;
            let more = match held.is_empty() {
                true => take(line),
                false => {
                    held.push_str(line);
                    let more = take(&held);
                    held.clear();
                    more
                }
            };
            if !more {
                return;
            }
        }
        held.push_str(rest);
    }
    take(&held);
}

/// A line without the one break that ends it.
pub fn without_break(line: &str) -> &str {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line)
}

/// One line of the rope, without its terminator.
pub fn row_text(text: &Rope, row: usize) -> String {
    let (start, end) = content_range(text, row);
    text.slice(start..end).chars().collect()
}


impl Pattern {
    /// Every match inside `start..end` of a document, in characters and in
    /// order, at most `limit` of them. A regex is matched a line at a time, as
    /// everywhere, so the walk is the lines the span touches.
    pub fn find_in(&self, text: &Rope, start: usize, end: usize, limit: usize) -> Vec<(usize, usize)> {
        self.find_while(text, start, end, limit, &|| true)
    }

    /// [`Pattern::find_in`], given up on once `go` says so.
    fn find_while(&self, text: &Rope, start: usize, end: usize, limit: usize, go: &impl Fn() -> bool) -> Vec<(usize, usize)> {
        let end = end.min(text.len_chars());
        let mut out = Vec::new();
        if limit == 0 || start > end {
            return out;
        }
        match self {
            Pattern::Plain(needle) => needle
                .find_while(text, start, end, limit, go)
                .into_iter()
                .map(|at| (at, at + needle.width()))
                .collect(),
            Pattern::Regex { .. } => {
                let mut line_start = text.line_to_char(text.char_to_line(start));
                each_line(text, line_start, |line| {
                    if line_start > end || !go() {
                        return false;
                    }
                    let mut more = true;
                    self.walk_chars(without_break(line), 0, |s, e| {
                        let (s, e) = (line_start + s, line_start + e);
                        if s >= start && e <= end {
                            out.push((s, e));
                        }
                        more = e <= end && out.len() < limit;
                        more
                    });
                    line_start += line.chars().count();
                    more
                });
                out
            }
        }
    }

    /// The last match wholly inside `start..end`. A regex walks back a line at a
    /// time, so it costs the distance to it.
    fn last_in(&self, text: &Rope, start: usize, end: usize) -> Option<(usize, usize)> {
        let end = end.min(text.len_chars());
        if start > end {
            return None;
        }
        if let Pattern::Plain(needle) = self {
            return needle.last_in(text, start, end).map(|at| (at, at + needle.width()));
        }
        (text.char_to_line(start)..=text.char_to_line(end)).rev().find_map(|row| {
            let line_start = text.line_to_char(row);
            self.spans(&row_text(text, row))
                .into_iter()
                .map(|(s, e)| (line_start + s, line_start + e))
                .rfind(|&(s, e)| s >= start && e <= end)
        })
    }

    /// What the match at exactly `start..end` becomes, or `None` when that is
    /// not a match.
    fn replacement_at(&self, text: &Rope, start: usize, end: usize, replacement: &Replacement) -> Option<String> {
        let row = text.char_to_line(start.min(text.len_chars()));
        let line_start = text.line_to_char(row);
        let line = row_text(text, row);
        // Nothing past where it would start is read.
        let (from, to) = (byte_of(&line, start - line_start), byte_of(&line, end.saturating_sub(line_start)));
        let mut hit = None;
        self.walk(&line, 0, |start, end, region| {
            if (start, end) == (from, to) {
                hit = Some(Hit { start, end, region: region.cloned() });
            }
            start < from
        });
        let hit = hit?;
        Some(replacement.of(&line, &hit))
    }

    /// Every match inside `from..to` with what it becomes: what Replace All
    /// writes, one line's matches found once. Only the lines of the `known`
    /// matches are read, when all of them are.
    fn replacements(&self, text: &Rope, (from, to): (usize, usize), known: Option<&[(usize, usize)]>, replacement: &Replacement) -> Vec<((usize, usize), String)> {
        let to = to.min(text.len_chars());
        if from > to {
            return Vec::new();
        }
        // Plain text becomes the same thing everywhere, so no line is read out.
        if let Pattern::Plain(_) = self {
            return self
                .find_in(text, from, to, usize::MAX)
                .into_iter()
                .map(|(start, end)| {
                    let was = text.slice(start..end).to_string();
                    let hit = Hit { start: 0, end: was.len(), region: None };
                    ((start, end), replacement.of(&was, &hit))
                })
                .collect();
        }
        let mut out = Vec::new();
        let mut rows: Vec<usize> = match known {
            Some(known) => known.iter().filter(|(s, e)| *s >= from && *e <= to).map(|(s, _)| text.char_to_line(*s)).collect(),
            None => (text.char_to_line(from)..=text.char_to_line(to)).collect(),
        };
        rows.dedup();
        for row in rows {
            let line = row_text(text, row);
            let line_start = text.line_to_char(row);
            let hits = self.hits(&line);
            let (mut byte, mut chars) = (0, 0);
            for hit in hits {
                chars += line[byte..hit.start].chars().count();
                let start = line_start + chars;
                chars += line[hit.start..hit.end].chars().count();
                byte = hit.end;
                let end = line_start + chars;
                if start >= from && end <= to {
                    out.push(((start, end), replacement.of(&line, &hit)));
                }
            }
        }
        out
    }
}

/// A query as it is looked for in a document: how a match is decided, and where
/// one may be. A match is wholly inside one of the places, or it is none.
pub struct Search {
    pub pattern: Pattern,
    within: Option<Ranges>,
}

impl Search {
    /// Asked of the whole document.
    pub fn everywhere(pattern: Pattern) -> Search {
        Search { pattern, within: None }
    }

    fn places(&self, text: &Rope) -> Ranges {
        self.within.clone().unwrap_or_else(|| [(0, text.len_chars())].into())
    }

    /// Every match, in order, at most `limit` of them. Cut short once `go` says
    /// `false`, which it must then go on saying: the list is not to be used.
    pub fn every(&self, text: &Rope, limit: usize, go: &impl Fn() -> bool) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for &(start, end) in self.places(text).iter() {
            out.extend(self.pattern.find_while(text, start, end, limit - out.len(), go));
            if out.len() >= limit || !go() {
                break;
            }
        }
        out
    }

    /// The first match at or after `from`, round to the first of all. Costs the
    /// distance to it; `go` is as in [`Search::every`].
    pub fn next(&self, text: &Rope, from: usize, go: &impl Fn() -> bool) -> Option<(usize, usize)> {
        let places = self.places(text);
        let first = |start, end| self.pattern.find_while(text, start, end, 1, go).first().copied();
        let after = places.iter().filter(|(_, end)| *end >= from).find_map(|&(start, end)| first(start.max(from), end));
        after.or_else(|| {
            places.iter().filter(|(start, _)| *start < from).find_map(|&(start, end)| {
                // What starts at `from` or later was just looked for.
                let end = match &self.pattern {
                    Pattern::Plain(needle) => end.min(from.saturating_add(needle.width())),
                    Pattern::Regex { .. } => end,
                };
                first(start, end)
            })
        })
    }

    /// The last match that ends at or before `from`, round to the last of all.
    /// Plain text is read forwards from where its place starts, since a rope is
    /// not read from the right.
    pub fn previous(&self, text: &Rope, from: usize) -> Option<(usize, usize)> {
        let places = self.places(text);
        let last = |above: usize, upto: usize| {
            places
                .iter()
                .rev()
                .filter(|(start, end)| *start < upto && *end > above)
                .find_map(|&(start, end)| self.pattern.last_in(text, start.max(above), end.min(upto)))
        };
        // What ends at `from` or before was just looked for.
        let above = match &self.pattern {
            Pattern::Plain(needle) => from.saturating_sub(needle.width()),
            Pattern::Regex { .. } => 0,
        };
        last(0, from).or_else(|| last(above, usize::MAX))
    }

    /// What the match at exactly `start..end` becomes, or `None` when that is
    /// not a match.
    pub fn replacement_at(&self, text: &Rope, start: usize, end: usize, replacement: &Replacement) -> Option<String> {
        self.places(text)
            .iter()
            .any(|&(from, to)| from <= start && end <= to)
            .then(|| self.pattern.replacement_at(text, start, end, replacement))?
    }

    /// Every match with what it becomes. `known` is where they are, when that
    /// has been found already.
    pub fn replacements(&self, text: &Rope, known: Option<&[(usize, usize)]>, replacement: &Replacement) -> Vec<((usize, usize), String)> {
        self.places(text).iter().flat_map(|&place| self.pattern.replacements(text, place, known, replacement)).collect()
    }
}

/// The first of `matches` at or after `from`, round to the first; or, going
/// back, the last that ends at or before it, round to the last.
pub fn step_among(matches: &[(usize, usize)], from: usize, forward: bool) -> Option<(usize, usize)> {
    match forward {
        true => matches.get(matches.partition_point(|&(start, _)| start < from)).or(matches.first()),
        false => match matches.partition_point(|&(_, end)| end <= from) {
            0 => matches.last(),
            before => matches.get(before - 1),
        },
    }
    .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fast walk against the plain meaning of a match, over texts long
    /// enough to be in many pieces and letters chosen to collide.
    #[test]
    fn the_walk_finds_what_reading_every_character_finds() {
        let mut roll = crate::testing::dice(7);
        let letters: Vec<char> = "aAbKk\u{212a}iI\u{130}\u{e9}\u{c9}\u{df}\u{1e9e} \n_\u{1f600}".chars().collect();
        for round in 0..400 {
            let long = if round % 8 == 0 { 6000 } else { 40 };
            let text: String = (0..long).map(|_| letters[roll(letters.len())]).collect();
            let rope = Rope::from_str(&text);
            let chars: Vec<char> = text.chars().collect();
            let from = roll(long);
            let query: String = chars[from..(from + 1 + roll(3)).min(long)].iter().collect();
            let (case, whole) = (roll(2) == 0, roll(3) == 0);
            let needle = Needle::new(&query, case, whole, " _");
            let (start, end) = (roll(long / 2), long - roll(long / 2));
            let mut slow = Vec::new();
            let mut at = start;
            while at + needle.width() <= end.min(long) {
                let matches = needle.chars.iter().zip(&chars[at..]).all(|(w, c)| {
                    *w == if case { *c } else { c.to_lowercase().next().unwrap() }
                });
                if matches && (!whole || needle.bounded(&rope, at, at + needle.width())) {
                    slow.push(at);
                    at += needle.width();
                } else {
                    at += 1;
                }
            }
            assert_eq!(needle.find_in(&rope, start, end, usize::MAX), slow, "{query:?} in {text:?} {start}..{end}");
            if !slow.is_empty() {
                assert!(needle.is_in(&text));
            }
        }
    }

    fn pattern(query: &str, regex: bool) -> Pattern {
        Query { text: query.into(), case: true, regex, ..Default::default() }.pattern(" \n").unwrap()
    }

    fn within(query: &str, regex: bool, places: &[(usize, usize)]) -> Search {
        Search { pattern: pattern(query, regex), within: Some(places.into()) }
    }

    fn go() -> bool {
        true
    }

    /// A pattern steps through a document both ways, wrapping, and each match
    /// is as wide as what it matched — across lines, since every line is asked.
    #[test]
    fn a_pattern_steps_through_a_document() {
        let text = Rope::from_str("a1 b22\nc333\n");
        let digits = pattern(r"\d+", true);
        assert_eq!(digits.find_in(&text, 0, text.len_chars(), usize::MAX), [(1, 2), (4, 6), (8, 11)]);
        let digits = Search::everywhere(digits);
        assert_eq!(digits.next(&text, 2, &go), Some((4, 6)));
        assert_eq!(digits.next(&text, 9, &go), Some((1, 2)), "past the last, round to the first");
        assert_eq!(digits.previous(&text, 8), Some((4, 6)));
        assert_eq!(digits.previous(&text, 1), Some((8, 11)), "before the first, round to the last");
        // And plain text is the same answers through the needle.
        assert_eq!(Search::everywhere(pattern("b22", false)).next(&text, 0, &go), Some((3, 6)));
    }

    /// Read from part way in, a line still starts where it starts.
    #[test]
    fn a_line_read_from_part_way_keeps_its_edges() {
        assert_eq!(pattern("^a", true).spans_from("aaa", 1), []);
        assert_eq!(pattern(r"\ba", true).spans_from("aa a", 1), [(3, 4)]);
        let word = Query { text: "a".into(), case: true, whole_word: true, ..Default::default() }.pattern(" ").unwrap();
        assert_eq!(word.spans_from("aa a", 1), [(3, 4)]);
        assert_eq!(pattern("é", false).spans_from("éé", 1), [(1, 2)]);
    }

    /// A match becomes its replacement with its groups in it, and something
    /// that is not exactly a match becomes nothing.
    #[test]
    fn a_match_is_replaced_with_its_groups() {
        let text = Rope::from_str("x=1 y=22\n");
        let pair = pattern(r"(\w)=(\d+)", true);
        assert_eq!(pair.replacement_at(&text, 4, 8, &pair.replacement("$2:$1", false)).as_deref(), Some("22:y"));
        assert_eq!(pair.replacement_at(&text, 4, 7, &pair.replacement("$2:$1", false)), None, "not the whole match");
        assert_eq!(
            pair.replacements(&text, (0, text.len_chars()), None, &pair.replacement("<$0>", false)),
            [((0, 3), "<x=1>".to_string()), ((4, 8), "<y=22>".to_string())]
        );
    }

    /// What a replacement can say besides its text and the first nine groups.
    #[test]
    fn a_replacement_says_breaks_signs_and_any_group() {
        let becomes = |regex: &str, line: &str, typed: &str| {
            let pattern = pattern(regex, true);
            replaced(line, &pattern, &pattern.replacement(typed, false)).unwrap()
        };
        assert_eq!(becomes("a(b)", "ab", r"\n\t\r\n[\\n]"), "\n\t\n[\\n]");
        assert_eq!(becomes("a(b)", "ab", r"$$1 \$1 $1 \1 \d é$"), r"$1 $1 b b \d é$");
        let eleven = "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)";
        assert_eq!(becomes(eleven, "abcdefghijk", "$11 ${10} ${1}1 $12 $99"), "k j a1 a2 i9");
        assert_eq!(becomes("a(b)", "ab", "$10"), "b0", "the first, with a nought after it");
        let named = "(?<key>\\w+)=(?<value>\\w+)|(?<key>\\w+)";
        assert_eq!(becomes(named, "a=b c", "${key}:${value}"), "a:b c:");
        assert_eq!(becomes("a(b)", "ab", "${name} ${ $"), "${name} ${ $");
        // Text is only text.
        let plain = pattern("ab", false);
        assert_eq!(replaced("ab", &plain, &plain.replacement(r"$1\n", false)).as_deref(), Some(r"$1\n"));
    }

    /// A pattern that can match nothing finds only where it matches something,
    /// and finishes: it used to find the same empty match for ever.
    #[test]
    fn an_empty_match_is_stepped_past() {
        let text = Rope::from_str("baab\n");
        assert_eq!(pattern("a*", true).find_in(&text, 0, text.len_chars(), usize::MAX), [(1, 3)]);
    }


    /// The two answers a needle is built with, and what each of them changes:
    /// capitals, and whether a match has to be a word.
    #[test]
    fn what_counts_as_a_match() {
        let text = Rope::from_str("Foo food foo\nFOO\n");
        let sep = " \t\n";

        let any = Needle::new("foo", false, false, sep);
        assert_eq!(any.find_in(&text, 0, text.len_chars(), usize::MAX), [0, 4, 9, 13]);
        assert_eq!(any.width(), 3);

        // Capitals as written: `Foo` and `FOO` are gone, and the `foo` inside
        // `food` is not — that is the other question.
        let exact = Needle::new("foo", true, false, sep);
        assert_eq!(exact.find_in(&text, 0, text.len_chars(), usize::MAX), [4, 9]);

        // Whole words: `food` is not one of them, whatever the capitals say.
        let word = Needle::new("foo", false, true, sep);
        assert_eq!(word.find_in(&text, 0, text.len_chars(), usize::MAX), [0, 9, 13]);

        // `limit` is what makes a chord cost the distance to the next hit
        // rather than the length of the file.
        assert_eq!(any.find_in(&text, 0, text.len_chars(), 1), [0]);
    }

    /// A match is not looked for inside the one before it.
    ///
    /// The rest of the program depends on this: every match becomes a caret,
    /// and carets that touch are merged, so overlapping hits arrive at
    /// `set_carets` as one fat selection with a replacement each and all but
    /// the first dropped on the floor — `aaaa` replaced `aa` -> `b` came out
    /// `b` and said "replaced 3 matches".
    #[test]
    fn matches_do_not_overlap() {
        let sep = " \n";
        let text = Rope::from_str("aaaa");
        let needle = Needle::new("aa", false, false, sep);
        assert_eq!(needle.find_in(&text, 0, 4, usize::MAX), [0, 2]);

        // An odd number over: the tail that cannot hold another one is not one.
        let text = Rope::from_str("aaaaa");
        assert_eq!(needle.find_in(&text, 0, 5, usize::MAX), [0, 2]);

        // Four spaces are two pairs, which is what collapsing runs of them by
        // hand actually asks for.
        let text = Rope::from_str("a    b");
        assert_eq!(Needle::new("  ", false, false, sep).find_in(&text, 0, 6, usize::MAX), [1, 3]);

        // Stepping from a place that is itself a match agrees with the list,
        // which is every step after the first one: a step lands on a match's
        // start or end, and from there the next walk lines up with the walk
        // from zero.
        let text = Rope::from_str("aaaa");
        assert_eq!(needle.next(&text, 0), Some(0));
        assert_eq!(needle.next(&text, 2), Some(2));
        let search = Search::everywhere(Pattern::Plain(needle.clone()));
        assert_eq!(search.previous(&text, 4), Some((2, 4)));
        assert_eq!(search.previous(&text, 2), Some((0, 2)));

        // And from inside one it does not, which is the edge `next` documents:
        // a forward step is aligned to where the caret is, and the list is
        // aligned to the start of the file. Only a needle that overlaps itself
        // can tell the difference, and only until the first step.
        assert_eq!(needle.next(&text, 1), Some(1));

        // A window that matches but is not a whole word is not a match, so
        // the one that really is may still start inside it.
        let text = Rope::from_str("aaa aa");
        let word = Needle::new("aa", false, true, sep);
        assert_eq!(word.find_in(&text, 0, 6, usize::MAX), [4]);
    }

    /// Next and previous both wrap, and one undoes the other — which is what
    /// makes stepping through a file with two chords land back where it began.
    #[test]
    fn stepping_wraps_in_both_directions() {
        let text = Rope::from_str("foo bar foo\n");
        let needle = Needle::new("foo", false, false, " \n");

        assert_eq!(needle.next(&text, 0), Some(0));
        assert_eq!(needle.next(&text, 1), Some(8));
        assert_eq!(needle.next(&text, 9), Some(0), "past the last one is the first");
        let search = Search::everywhere(Pattern::Plain(needle));
        assert_eq!(search.previous(&text, 8), Some((0, 3)));
        assert_eq!(search.previous(&text, 0), Some((8, 11)), "before the first is the last");
    }

    /// Asked of some places, a match is wholly inside one of them: listed,
    /// stepped to and replaced there, and nowhere else.
    #[test]
    fn a_search_of_some_places_stays_in_them() {
        let text = Rope::from_str("foo foo\nfoo foo foo\nfoo\n");
        let every = [(0, 3), (4, 7), (8, 11), (12, 15), (16, 19), (20, 23)];
        for regex in [false, true] {
            // The second place cuts the match before it and holds the next.
            let search = within("foo", regex, &[(4, 11), (13, 19)]);
            let found = search.every(&text, usize::MAX, &go);
            assert_eq!(found, [(4, 7), (8, 11), (16, 19)]);
            assert_eq!(search.every(&text, 2, &go), found[..2]);
            for from in 0..=text.len_chars() {
                assert_eq!(search.next(&text, from, &go), step_among(&found, from, true), "after {from}");
                assert_eq!(search.previous(&text, from), step_among(&found, from, false), "before {from}");
            }
            let bar = search.pattern.replacement("bar", false);
            for known in [None, Some(found.as_slice())] {
                let replaced: Vec<_> = search.replacements(&text, known, &bar).into_iter().map(|(at, _)| at).collect();
                assert_eq!(replaced, found);
            }
            for at in every {
                assert_eq!(search.replacement_at(&text, at.0, at.1, &bar).is_some(), found.contains(&at));
            }
            // Places left behind by a text that got shorter hold nothing.
            let gone = within("foo", regex, &[(2, 2), (90, 99)]);
            assert_eq!(gone.every(&text, usize::MAX, &go), []);
            assert_eq!(gone.next(&text, 1, &go), None);
            assert_eq!(gone.previous(&text, 95), None);
            assert!(gone.replacements(&text, None, &bar).is_empty());
        }
    }

    /// Told to stop, a walk stops: what it read is the start of the text.
    #[test]
    fn a_walk_stops_when_it_is_told_to() {
        let text = Rope::from_str(&"foo bar\n".repeat(100_000));
        for regex in [false, true] {
            let asked = std::cell::Cell::new(0);
            let few = || {
                asked.set(asked.get() + 1);
                asked.get() < 10
            };
            let found = Search::everywhere(pattern("foo", regex)).every(&text, usize::MAX, &few);
            assert!(found.len() < 10_000, "{} found", found.len());
            asked.set(0);
            assert_eq!(Search::everywhere(pattern("nothing", regex)).next(&text, 0, &few), None);
            assert!(asked.get() < 20);
        }
    }

    /// The byte a match is looked for by is one every character that folds to
    /// the needle's first can begin with.
    #[test]
    fn every_character_is_found_by_what_it_folds_to() {
        assert!((NONE_FOLD..=char::MAX).all(|c| folded(c, false) == c));
        for c in '\0'..NONE_FOLD {
            let lead = c.encode_utf8(&mut [0; 4]).as_bytes()[0];
            let to = folded(c, false);
            // The rest are found by their own first byte, which this says of all.
            if to != c || c.is_ascii() {
                match Starts::of(to, false) {
                    Starts::Bytes(a, b, c) => assert!([a, b, c].contains(&lead), "{to:?}"),
                    Starts::Anywhere => {}
                }
            }
        }
        assert!(matches!(Starts::of('\u{e9}', false), Starts::Bytes(..)));
    }

    /// Lines read off the pieces of a rope are the lines the rope has.
    #[test]
    fn lines_off_the_pieces_are_the_ropes() {
        let mut roll = crate::testing::dice(11);
        for _ in 0..200 {
            let text: String = (0..roll(6000)).map(|_| ["a", "\u{e9}", "\n", "\r\n", "\r", "long words "][roll(6)]).collect();
            let rope = Rope::from_str(&text);
            let from = roll(rope.len_lines());
            let mut lines = Vec::new();
            each_line(&rope, rope.line_to_char(from), |line| {
                lines.push(line.to_string());
                true
            });
            assert_eq!(lines, rope.lines_at(from).map(|line| line.to_string()).collect::<Vec<_>>());
        }
    }

    /// The last match is found however far back it is, and where it straddles
    /// two of the pieces looked through.
    #[test]
    fn the_last_match_is_found_far_back() {
        let needle = Needle::new("needle", false, false, " ");
        for after in [0, 1, BACKWARDS - 6, BACKWARDS - 3, BACKWARDS, BACKWARDS * 3 - 2, BACKWARDS * 9] {
            let text = Rope::from_str(&format!("needle {}Needle{}", "\u{e9}x".repeat(9), ".".repeat(after)));
            assert_eq!(needle.last_in(&text, 0, text.len_chars()), Some(25), "{after} from the end");
            assert_eq!(needle.last_in(&text, 26, text.len_chars()), None);
            assert_eq!(needle.last_in(&text, 0, 30), Some(0));
        }
    }

    /// A letter that lowers to two characters is folded as the text is.
    #[test]
    fn a_capital_that_lowers_to_two_characters_is_found() {
        let text = Rope::from_str("x \u{130}stanbul");
        let needle = Needle::new("\u{130}stanbul", false, false, " ");
        assert_eq!(needle.find_in(&text, 0, text.len_chars(), usize::MAX), [2]);
        assert_eq!(needle.width(), 8);
    }

    /// Replace All writes what replacing each match on its own would.
    #[test]
    fn all_the_replacements_are_each_of_them() {
        let text = Rope::from_str("Foo foo\r\nxFOO \u{e9}foo\n");
        for (query, regex) in [("foo", false), ("f(o+)", true)] {
            let pattern = Query { text: query.into(), regex, ..Default::default() }.pattern(" \n").unwrap();
            let bar = pattern.replacement("bar", true);
            let all = pattern.replacements(&text, (0, text.len_chars()), None, &bar);
            assert_eq!(all.iter().map(|(at, _)| *at).collect::<Vec<_>>(), pattern.find_in(&text, 0, text.len_chars(), usize::MAX));
            for ((start, end), becomes) in all {
                assert_eq!(pattern.replacement_at(&text, start, end, &bar), Some(becomes));
            }
        }
    }

    /// What "preserve case" answers, and what it refuses to guess at.
    #[test]
    fn a_replacement_wears_the_capitals_of_what_it_replaced() {
        assert_eq!(preserving("foo", "bar"), "bar");
        assert_eq!(preserving("FOO", "bar"), "BAR");
        assert_eq!(preserving("Foo", "bar"), "Bar");
        assert_eq!(preserving("Foo", "barBaz"), "BarBaz", "only the front is decided");
        // A shape it cannot name is a shape it does not invent: `fOo` and
        // `iOS` are somebody's spelling, and the replacement goes in as typed.
        assert_eq!(preserving("fOo", "bar"), "bar");
        // Nothing with a letter in it has no case to keep.
        assert_eq!(preserving("42", "bar"), "bar");
    }
}
