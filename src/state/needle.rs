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

use std::borrow::Cow;
use std::sync::{Arc, LazyLock};

use ropey::Rope;
use serde::{Deserialize, Serialize};
use syntect::parsing::{Regex, Region};

use super::haystack::Haystack;
use super::stoppable::Stoppable;

/// How what is typed is matched: the boxes of a find row that say what a match
/// is, whichever of the rows they are on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Matching {
    /// Whether the capitals in the query have to be the capitals in the text.
    pub case: bool,
    /// Whether a match has to be a whole word: what `\b` means, without a
    /// pattern language to say it in.
    pub whole_word: bool,
    /// Whether the query is an Oniguruma pattern rather than text.
    pub regex: bool,
    /// Whether a pattern may go on past the end of a line. One that names a
    /// break does so whatever this says, since it could match nothing else.
    pub lines: bool,
    /// Whether a letter is any letter that differs only by its accents.
    pub any_accent: bool,
}

/// What the row over a document is asking, whole: two answers that differ in
/// any of these are answers to different questions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub how: Matching,
    /// The only places it is asked of, in order and disjoint; `None` is the
    /// whole document.
    pub within: Option<Ranges>,
}

/// Stretches of a document, in characters.
pub type Ranges = std::sync::Arc<[(usize, usize)]>;

impl Query {
    /// The matcher this asks for; `Err` says why a pattern will not compile.
    pub fn pattern(&self, separators: &str) -> Result<Pattern, String> {
        Pattern::new(&self.text, self.how, separators)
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
/// the first of what its capital lowers to, so the two small sigmas are one. A
/// dotless i is not the small letter of its capital.
fn folded(c: char, case: bool) -> char {
    match case {
        true => c,
        false if c.is_ascii() => c.to_ascii_lowercase(),
        false => {
            let mut capitals = c.to_uppercase();
            let capital = capitals.next().filter(|_| capitals.next().is_none() && c != 'ı').unwrap_or(c);
            capital.to_lowercase().next().unwrap_or(c)
        }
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

/// How a query matches: as written, or as an Oniguruma pattern — the engine
/// Find Files Named and the colourer already use.
///
/// A pattern is matched a line at a time unless it can go on past the end of
/// one ([`Matching::lines`]): a line is all that is then read, and `\s` or
/// `[^x]` stays inside it.
#[derive(Clone, Debug)]
pub enum Pattern {
    Plain(Needle),
    Regex {
        regex: Engine,
        /// What a match has to be, when that is a whole word.
        words: Option<Words>,
        /// It matches places and never text: `^`, `(?=x)`.
        is_of_places: bool,
        /// Matched against the whole text rather than each line of it.
        lines: bool,
        /// It asks for a `\r` that is not half of a `\r\n`, so breaks stay as they are.
        is_raw: bool,
        any_accent: bool,
        /// The query was text, and so is what replaces it.
        is_text: bool,
    },
}

/// What a word ends at, and the pattern looked for between two such ends.
#[derive(Clone, Debug)]
pub struct Words {
    separators: String,
    regex: Engine,
}

/// A pattern as it is run. One asked of a whole text can be stopped on the way:
/// there a match may be a long way off, where a line is soon read.
#[derive(Clone, Debug)]
pub struct Engine {
    regex: Regex,
    stoppable: Option<Arc<Stoppable>>,
}

impl Engine {
    fn new(pattern: String, lines: bool, may_be_empty: bool) -> Engine {
        let stoppable = if lines { Stoppable::new(&pattern, may_be_empty).map(Arc::new) } else { None };
        Engine { regex: Regex::new(pattern), stoppable }
    }

    fn find(&self, text: &str, from: usize, region: &mut Region, may_be_empty: bool, go: &impl Fn() -> bool) -> Option<(usize, usize)> {
        let from = match &self.stoppable {
            Some(stoppable) => stoppable.first(text, from, go)?,
            None => from,
        };
        // Always to the end: the engine lets no match go past where a search stops.
        self.regex.search(text, from, text.len(), Some(region), may_be_empty).then(|| region.pos(0)).flatten()
    }
}

impl Words {
    fn new(pattern: &str, separators: &str, lines: bool) -> Words {
        // What `is_word_char` says, as a class.
        let word = format!(
            r"[[^\s{}]&&[\x00-\x7f\p{{Alphabetic}}\p{{N}}\x{{300}}-\x{{36f}}\x{{1ab0}}-\x{{1aff}}\x{{1dc0}}-\x{{1dff}}\x{{200c}}\x{{200d}}\x{{20d0}}-\x{{20ff}}\x{{fe20}}-\x{{fe2f}}]]",
            separators.chars().filter(|c| !c.is_whitespace()).map(|c| format!(r"\x{{{:x}}}", u32::from(c))).collect::<String>(),
        );
        let bounded = format!("(?<!{word})(?:{pattern})(?!{word})");
        // A comment at its end takes the bracket with it.
        let is_read = Regex::try_compile(&bounded).is_none();
        Words { separators: separators.to_string(), regex: Engine::new(if is_read { bounded } else { pattern.to_string() }, lines, false) }
    }
}

/// Whether all a pattern can match is places, so that a match of no text is
/// what was asked for: `a*` finds one everywhere, and nobody wants those.
pub fn is_of_places(pattern: &str) -> bool {
    /// One group, from after its bracket to after the one that closes it:
    /// whether it can match text.
    fn takes_text(pattern: &[char], at: &mut usize, asserts: &mut bool) -> bool {
        let mut takes = false;
        while let Some(&c) = pattern.get(*at) {
            *at += 1;
            let rest = &pattern[*at..];
            match c {
                ')' => return takes,
                '|' | '*' | '+' | '?' => {}
                '^' | '$' => *asserts = true,
                '{' => match rest.iter().position(|c| *c == '}').filter(|end| rest[..*end].iter().all(|c| c.is_ascii_digit() || *c == ',')) {
                    Some(end) => *at += end + 1,
                    None => takes = true,
                },
                '\\' => {
                    match rest.first() {
                        Some('b' | 'B' | 'A' | 'z' | 'Z' | 'G') => *asserts = true,
                        _ => takes = true,
                    }
                    *at += 1;
                }
                '[' => {
                    takes = true;
                    let mut depth = 1;
                    *at += rest.iter().take_while(|c| **c == '^').count();
                    // A bracket that comes first is one of the characters.
                    *at += usize::from(pattern.get(*at) == Some(&']'));
                    while let Some(&c) = pattern.get(*at).filter(|_| depth > 0) {
                        *at += 1;
                        match c {
                            '\\' => *at += 1,
                            '[' => depth += 1,
                            ']' => depth -= 1,
                            _ => {}
                        }
                    }
                }
                '(' => {
                    let opens = |with: &str| rest.iter().copied().take(with.len()).eq(with.chars());
                    if let Some(with) = ["?=", "?!", "?<=", "?<!"].into_iter().find(|with| opens(with)) {
                        *at += with.len();
                        takes_text(pattern, at, asserts);
                        *asserts = true;
                    } else if opens("?#") {
                        *at += rest.iter().position(|c| *c == ')').map_or(rest.len(), |end| end + 1);
                    } else if opens("?") {
                        // A name, or flags, which may be all there is in it.
                        let end = rest[1..].iter().position(|c| !matches!(c, '<' | '\'' | '-' | '_') && !c.is_alphanumeric());
                        let end = end.map_or(rest.len(), |end| end + 1);
                        match rest.get(end) {
                            Some(')') => *at += end + 1,
                            Some(':' | '>') => {
                                *at += end + 1;
                                takes |= takes_text(pattern, at, asserts);
                            }
                            _ => return true,
                        }
                    } else if opens("*") {
                        return true;
                    } else {
                        takes |= takes_text(pattern, at, asserts);
                    }
                }
                _ => takes = true,
            }
        }
        takes
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let (mut at, mut asserts) = (0, false);
    !takes_text(&pattern, &mut at, &mut asserts) && asserts
}

/// Where a step from a caret starts to look. A bare one may be on a place
/// already found, which is not found again.
pub fn step_from(caret: &super::Caret, len: usize, forward: bool, is_of_places: bool) -> usize {
    let (start, end) = caret.range();
    match (forward, is_of_places && start == end) {
        (true, false) => end.min(len),
        (true, true) => end.min(len) + 1,
        (false, false) => start.min(len),
        // Before the first place is the last.
        (false, true) => start.min(len).checked_sub(1).unwrap_or(usize::MAX),
    }
}

/// One match, in bytes of what was asked, with the groups there are.
struct Hit {
    start: usize,
    end: usize,
    region: Region,
}

/// What a pattern says of breaks: nothing, that there is one whatever it is
/// written as, or which characters it is written as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Breaks {
    None,
    Named,
    Raw,
}

/// A pattern as it is asked of a [`Haystack`], where a break is always `\n`,
/// and whether it names a break itself.
fn breaks_read(pattern: &str) -> (String, Breaks) {
    let mut out = String::with_capacity(pattern.len());
    let mut names_one = pattern.contains('\n');
    let mut is_raw = false;
    let mut is_in_class = false;
    let mut rest = pattern;
    while let Some(c) = rest.chars().next() {
        // `\r\n?` is a break of any kind, not one there may be.
        if let Some(after) = rest.strip_prefix(r"\r\n") {
            out.push_str(r"\n");
            names_one = true;
            rest = after.strip_prefix('?').unwrap_or(after);
            continue;
        }
        let taken = match c {
            '\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            _ => c.len_utf8(),
        };
        names_one |= matches!(&rest[..taken], r"\n" | r"\R");
        match c {
            '[' => is_in_class = true,
            ']' => is_in_class = false,
            _ => {}
        }
        // `\r?\n` is any break too.
        is_raw |= &rest[..taken] == r"\r" && !is_in_class && !rest[taken..].starts_with(r"?\n");
        out.push_str(&rest[..taken]);
        rest = &rest[taken..];
    }
    match is_raw {
        true => (pattern.to_string(), Breaks::Raw),
        false if names_one => (out, Breaks::Named),
        false => (out, Breaks::None),
    }
}

/// Text as a pattern that matches it and nothing else.
pub fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if r"\.*+?()[]{}|^$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

impl Pattern {
    /// `Err` says why a pattern will not compile, for the status line.
    pub fn new(query: &str, how: Matching, separators: &str) -> Result<Pattern, String> {
        let Matching { case, whole_word, regex, lines, any_accent } = how;
        // A break in a text is found however the file writes it, which only a pattern does.
        if !regex && !any_accent && !query.contains('\n') {
            return Ok(Pattern::Plain(Needle::new(query, case, whole_word, separators)));
        }
        let query = Haystack::new(query.into(), any_accent).text;
        let (query, breaks) = match regex {
            true => breaks_read(&query),
            false if query.contains('\n') => (escaped(&query), Breaks::Named),
            false => (escaped(&query), Breaks::None),
        };
        // `(?i)` is how a pattern says capitals do not count, so the box
        // beside the field says it the same way.
        let pattern = match case {
            true => query,
            false => format!("(?i){query}"),
        };
        if let Some(error) = Regex::try_compile(&pattern) {
            return Err(error.to_string());
        }
        let is_of_places = regex && is_of_places(&pattern);
        let lines = breaks != Breaks::None || regex && lines;
        Ok(Pattern::Regex {
            words: (whole_word && !is_of_places).then(|| Words::new(&pattern, separators, lines)),
            regex: Engine::new(pattern, lines, is_of_places),
            is_of_places,
            lines,
            is_raw: breaks == Breaks::Raw,
            any_accent,
            is_text: !regex,
        })
    }

    /// Whether a match may hold a break, and so is looked for in whole texts.
    pub fn crosses_lines(&self) -> bool {
        matches!(self, Pattern::Regex { lines: true, .. })
    }

    pub fn is_of_places(&self) -> bool {
        matches!(self, Pattern::Regex { is_of_places: true, .. })
    }

    /// Where a search of `start..end` ends. The line that begins there was only
    /// reached, so a place on it is not inside.
    fn end_of(&self, text: &Rope, (start, end): (usize, usize)) -> usize {
        let end = end.min(text.len_chars());
        let is_reached = self.is_of_places() && end > start && text.line_to_char(text.char_to_line(end)) == end;
        end - usize::from(is_reached)
    }

    /// The first match from byte `from` on that is a whole word, if it has to be.
    fn search(&self, text: &str, from: usize, region: &mut Region, go: &impl Fn() -> bool) -> Option<(usize, usize)> {
        let Pattern::Regex { regex, words, is_of_places, .. } = self else { return None };
        let mut find = |regex: &Engine, from| regex.find(text, from, region, *is_of_places, go);
        let mut found = find(regex, from)?;
        let Some(words) = words else { return Some(found) };
        // Between the ends of a word it may match otherwise: `a|ab` in `ab`.
        while !is_bounded(text, found.0, found.1, &words.separators) {
            let inside = find(&words.regex, found.0)?;
            let next = found.0 + text[found.0..].chars().next().map_or(1, char::len_utf8);
            found = match inside == found {
                true if next <= text.len() => find(&words.regex, next)?,
                true => return None,
                false => inside,
            };
        }
        Some(found)
    }

    fn haystack<'t>(&self, text: Cow<'t, str>) -> Haystack<'t> {
        match self {
            Pattern::Regex { any_accent: false, lines, is_raw, .. } if *is_raw || !lines => Haystack::same(text),
            Pattern::Plain(_) => Haystack::same(text),
            Pattern::Regex { any_accent, .. } => Haystack::new(text, *any_accent),
        }
    }

    /// Every match in a text from byte `from` on, in bytes and in order, with a
    /// regex's groups, until `take` says it has enough or `go` to stop.
    fn walk(&self, text: &str, mut from: usize, go: &impl Fn() -> bool, mut take: impl FnMut(usize, usize, Option<&Region>) -> bool) {
        match self {
            Pattern::Plain(needle) => {
                let rope = Rope::from_str(text);
                let width = needle.width();
                needle.scan(&rope, rope.byte_to_char(from), rope.len_chars(), go, |at| {
                    take(rope.char_to_byte(at), rope.char_to_byte(at + width), None)
                });
            }
            Pattern::Regex { is_of_places, .. } => {
                let mut region = Region::new();
                while from <= text.len() && go() {
                    let Some((start, end)) = self.search(text, from, &mut region, go) else { break };
                    if (end > start || *is_of_places) && !take(start, end, Some(&region)) {
                        return;
                    }
                    from = match end > start {
                        true => end,
                        false => start + text[start..].chars().next().map_or(1, char::len_utf8),
                    };
                }
            }
        }
    }

    /// Whether a text may match, before anything is built of it.
    pub fn is_in(&self, text: &str) -> bool {
        let has_one = |text: &str| {
            let mut found = false;
            self.walk(&self.haystack(text.into()).text, 0, &|| true, |_, _, _| {
                found = true;
                false
            });
            found
        };
        match self {
            Pattern::Plain(needle) => needle.is_in(text),
            Pattern::Regex { lines: true, .. } => has_one(text),
            Pattern::Regex { .. } => text.split(['\n', '\r']).any(has_one),
        }
    }

    /// Every match in `text`, in characters and in order, from character `from`
    /// on: what is before it is still what `^`, a word's edge and a look behind
    /// see.
    pub fn spans_from(&self, text: &str, from: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        self.walk_chars(text, byte_of(text, from), |start, end| {
            out.push((start, end));
            true
        });
        out
    }

    /// [`Pattern::walk`], in characters of the text itself.
    fn walk_chars(&self, text: &str, from: usize, mut take: impl FnMut(usize, usize) -> bool) {
        let hay = self.haystack(text.into());
        let (mut byte, mut chars) = (0, 0);
        let mut to_chars = |at: usize| {
            let at = hay.original(at);
            chars += text[byte..at].chars().count();
            byte = at;
            chars
        };
        self.walk(&hay.text, hay.at(from), &|| true, |start, end, _| {
            let start = to_chars(start);
            take(start, to_chars(end))
        });
    }

    /// Every match in a whole file, as the lines it is on and the character it
    /// starts at in the first.
    pub fn in_text(&self, text: &Rope) -> Vec<Place> {
        self.find_in(text, 0, self.end_of(text, (0, text.len_chars())), usize::MAX)
            .into_iter()
            .map(|(start, end)| {
                let line = text.char_to_line(start);
                let last = if self.crosses_lines() { text.char_to_line(end) } else { line };
                Place { line, col: start - text.line_to_char(line), last }
            })
            .collect()
    }

    /// What is typed in the replacement box, read once. For a regex `$1` or
    /// `\1` is a group, `${12}` and `${name}` too, `$0` the whole match, `\n` a
    /// line break, `\t` a tab, `\U`, `\L` and `\E` start and end capitals or small
    /// letters, `\u` and `\l` are for the next one, and `$$`, `\$` and `\\` the sign itself. Text
    /// is only text.
    pub fn replacement(&self, typed: &str, preserve: bool) -> Replacement {
        let mut pieces = Vec::new();
        let mut text = String::new();
        for (_, piece) in self.replacement_parts(typed) {
            match piece {
                Piece::Text(more) => text.push_str(&more),
                piece => {
                    if !text.is_empty() {
                        pieces.push(Piece::Text(std::mem::take(&mut text)));
                    }
                    pieces.push(piece);
                }
            }
        }
        if !text.is_empty() {
            pieces.push(Piece::Text(text));
        }
        Replacement { pieces, preserve }
    }

    /// What of a replacement is not only text, in bytes of it: `true` for a group
    /// the pattern has.
    pub fn replacement_marks(&self, typed: &str) -> Vec<(std::ops::Range<usize>, bool)> {
        let count = std::cell::LazyCell::new(|| self.group_names().len());
        self.replacement_parts(typed)
            .into_iter()
            .filter_map(|(at, piece)| match piece {
                Piece::Group(groups) => groups.iter().any(|group| *group < *count).then_some((at, true)),
                Piece::Letters(_) => Some((at, false)),
                Piece::Text(text) => (text != typed[at.clone()]).then_some((at, false)),
            })
            .collect()
    }

    /// The names of the groups, by number, the whole match first.
    fn group_names(&self) -> Vec<Option<String>> {
        let Pattern::Regex { regex, is_text: false, .. } = self else { return Vec::new() };
        let compiled = ferroni::Regex::builder(regex.regex.regex_str()).capture_group(true).build();
        compiled.map_or_else(|_| Vec::new(), |r| r.capture_names().map(|n| n.map(str::to_string)).collect())
    }

    /// A replacement in its parts, each with where it was typed.
    fn replacement_parts(&self, typed: &str) -> Vec<(std::ops::Range<usize>, Piece)> {
        let Pattern::Regex { is_text: false, .. } = self else {
            return vec![(0..typed.len(), Piece::Text(typed.to_string()))];
        };
        // Only some replacements ask.
        let names = std::cell::LazyCell::new(|| self.group_names());
        let mut parts = Vec::new();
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
            let letters = match (c, next) {
                ('\\', Some('U')) => Some(Letters::Capitals),
                ('\\', Some('L')) => Some(Letters::Small),
                ('\\', Some('E')) => Some(Letters::AsTheyAre),
                ('\\', Some('u')) => Some(Letters::OneCapital),
                ('\\', Some('l')) => Some(Letters::OneSmall),
                _ => None,
            };
            let (piece, left) = match (groups, letters) {
                (Some((groups, left)), _) => (Piece::Group(groups), left),
                (None, Some(letters)) => (Piece::Letters(letters), &after[1..]),
                (None, None) => {
                    let (put, taken) = match (c, next) {
                        // Both halves of a break are one: the text says which it uses.
                        ('\\', Some('r')) if after.starts_with("r\\n") => ('\n', 3),
                        ('\\', Some('n')) => ('\n', 1),
                        ('\\', Some('t')) => ('\t', 1),
                        ('\\', Some(sign @ ('\\' | '$'))) | ('$', Some(sign @ '$')) => (sign, 1),
                        _ => (c, 0),
                    };
                    (Piece::Text(put.to_string()), &after[taken..])
                }
            };
            parts.push((typed.len() - rest.len()..typed.len() - left.len(), piece));
            rest = left;
        }
        parts
    }
}

/// Where a match is in a file. `last` is the line it ends on, which is the one
/// after a break it ends with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub line: usize,
    pub col: usize,
    pub last: usize,
}

/// Whether both sides of `start..end` end a word.
fn is_bounded(text: &str, start: usize, end: usize, separators: &str) -> bool {
    let before = text[..start].chars().next_back();
    let after = text[end..].chars().next();
    let word = |c: Option<char>| c.is_some_and(|c| crate::state::is_word_char(c, separators));
    !word(before) && !word(after)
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
    /// How the letters after it are written.
    Letters(Letters),
}

#[derive(Clone, Copy)]
enum Letters {
    Capitals,
    Small,
    AsTheyAre,
    /// Only the next one.
    OneCapital,
    OneSmall,
}

impl Letters {
    fn write(self, text: &str, out: &mut String) {
        match self {
            Letters::Capitals | Letters::OneCapital => out.push_str(&text.to_uppercase()),
            Letters::Small | Letters::OneSmall => out.push_str(&text.to_lowercase()),
            Letters::AsTheyAre => out.push_str(text),
        }
    }
}

impl Replacement {
    /// `read` gives the text itself between two bytes of what was asked, which
    /// is what a group holds and what capitals are taken from.
    fn of(&self, (start, end): (usize, usize), region: Option<&Region>, read: impl Fn(usize, usize) -> String) -> String {
        let mut out = String::new();
        let (mut letters, mut one) = (Letters::AsTheyAre, None::<Letters>);
        let mut put = |text: &str, letters: Letters, one: &mut Option<Letters>| {
            let first = text.chars().next().filter(|_| one.is_some()).map_or(0, char::len_utf8);
            if first > 0 && let Some(one) = one.take() {
                one.write(&text[..first], &mut out);
            }
            letters.write(&text[first..], &mut out);
        };
        for piece in &self.pieces {
            match piece {
                Piece::Letters(one_letter @ (Letters::OneCapital | Letters::OneSmall)) => one = Some(*one_letter),
                Piece::Letters(all) => letters = *all,
                Piece::Text(text) => put(text, letters, &mut one),
                Piece::Group(groups) => {
                    if let Some((start, end)) = groups.iter().rev().find_map(|group| region?.pos(*group)) {
                        put(&read(start, end), letters, &mut one);
                    }
                }
            }
        }
        match self.preserve {
            true => preserving(&read(start, end), &out),
            false => out,
        }
    }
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
            Pattern::Regex { lines: true, .. } => Whole::new(self, text).find((start, end), start, limit, go),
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
            self.spans_from(&row_text(text, row), 0)
                .into_iter()
                .map(|(s, e)| (line_start + s, line_start + e))
                .rfind(|&(s, e)| s >= start && e <= end)
        })
    }

    /// What the match at exactly `start..end` becomes, or `None` when that is
    /// not a match.
    fn replacement_at(&self, text: &Rope, start: usize, end: usize, replacement: &Replacement) -> Option<String> {
        if let Pattern::Plain(needle) = self {
            let is_one = end == start + needle.width() && !needle.find_in(text, start, end, 1).is_empty();
            return is_one.then(|| replacement.of((start, end), None, |from, to| text.slice(from..to).to_string()));
        }
        let row = text.char_to_line(start.min(text.len_chars()));
        let line_start = text.line_to_char(row);
        let line = row_text(text, row);
        let hay = self.haystack(line.as_str().into());
        // Nothing past where it would start is read.
        let place = |at: usize| hay.at(byte_of(&line, at.saturating_sub(line_start)));
        let (from, to) = (place(start), place(end));
        let mut becomes = None;
        self.walk(&hay.text, 0, &|| true, |start, end, region| {
            if (start, end) == (from, to) {
                becomes = Some(replacement.of((start, end), region, |a, b| line[hay.original(a)..hay.original(b)].to_string()));
            }
            start < from
        });
        becomes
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
                .map(|at| (at, replacement.of(at, None, |from, to| text.slice(from..to).to_string())))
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
            let hay = self.haystack(line.as_str().into());
            let (mut byte, mut chars) = (0, 0);
            let mut to_chars = |at: usize| {
                let at = hay.original(at);
                chars += line[byte..at].chars().count();
                byte = at;
                line_start + chars
            };
            self.walk(&hay.text, 0, &|| true, |start, end, region| {
                let at = (to_chars(start), to_chars(end));
                if at.0 >= from && at.1 <= to {
                    out.push((at, replacement.of((start, end), region, |a, b| line[hay.original(a)..hay.original(b)].to_string())));
                }
                true
            });
        }
        out
    }
}

/// A whole document as a pattern that crosses lines is asked of it. Built once
/// a question, since it is a copy of the text.
struct Whole<'a> {
    pattern: &'a Pattern,
    text: &'a Rope,
    hay: Haystack<'static>,
}

impl<'a> Whole<'a> {
    fn new(pattern: &'a Pattern, text: &'a Rope) -> Whole<'a> {
        Whole { pattern, text, hay: pattern.haystack(Cow::Owned(text.to_string())) }
    }

    fn at(&self, char: usize) -> usize {
        self.hay.at(self.text.char_to_byte(char.min(self.text.len_chars())))
    }

    fn char(&self, at: usize) -> usize {
        self.text.byte_to_char(self.hay.original(at))
    }

    fn becomes(&self, replacement: &Replacement, at: (usize, usize), region: &Region) -> String {
        replacement.of(at, Some(region), |from, to| {
            self.text.byte_slice(self.hay.original(from)..self.hay.original(to)).to_string()
        })
    }

    /// The matches inside a place that start at `least` or later. Read from
    /// where the place starts: a match is not looked for inside another.
    fn find(&self, (start, end): (usize, usize), least: usize, limit: usize, go: &impl Fn() -> bool) -> Vec<(usize, usize)> {
        let end = end.min(self.text.len_chars());
        let mut out = Vec::new();
        if limit == 0 || start > end {
            return out;
        }
        self.pattern.walk(&self.hay.text, self.at(start), go, |from, to, _| {
            let at = (self.char(from), self.char(to));
            if at.0 >= least && at.1 <= end {
                out.push(at);
            }
            at.1 <= end && out.len() < limit
        });
        out
    }

    /// The first match that starts at byte `from` or later.
    fn first(&self, from: usize) -> Option<Hit> {
        let mut region = Region::new();
        let (start, end) = self.pattern.search(&self.hay.text, from, &mut region, &|| true)?;
        Some(Hit { start, end, region })
    }

    /// What each of `asked` becomes where it is exactly a match. One search
    /// says so of every place before the match it finds, so many carets cost
    /// one read of the text.
    fn replacements_at(&self, asked: &[(usize, usize)], replacement: &Replacement) -> Vec<Option<String>> {
        let mut read: Option<(usize, Option<Hit>)> = None;
        let becomes = |&(start, end): &(usize, usize)| {
            let from = self.at(start);
            let is_read = read.as_ref().is_some_and(|(since, hit)| *since <= from && hit.as_ref().is_none_or(|hit| from <= hit.start));
            if !is_read {
                read = Some((from, self.first(from)));
            }
            let hit = read.as_ref()?.1.as_ref()?;
            let is_one = (self.char(hit.start), self.char(hit.end)) == (start, end) && hit.start == from;
            is_one.then(|| self.becomes(replacement, (hit.start, hit.end), &hit.region))
        };
        asked.iter().map(becomes).collect()
    }

    fn replacements(&self, (from, to): (usize, usize), known: Option<&[(usize, usize)]>, replacement: &Replacement) -> Vec<((usize, usize), String)> {
        let to = to.min(self.text.len_chars());
        if from > to {
            return Vec::new();
        }
        if let Some(known) = known {
            let here: Vec<(usize, usize)> = known.iter().filter(|(start, end)| *start >= from && *end <= to).copied().collect();
            let becomes = self.replacements_at(&here, replacement);
            return here.into_iter().zip(becomes).filter_map(|(at, becomes)| Some((at, becomes?))).collect();
        }
        let mut out = Vec::new();
        self.pattern.walk(&self.hay.text, self.at(from), &|| true, |start, end, region| {
            let at = (self.char(start), self.char(end));
            if at.0 >= from && at.1 <= to {
                out.extend(region.map(|region| (at, self.becomes(replacement, (start, end), region))));
            }
            at.1 <= to
        });
        out
    }
}

/// A query as it is looked for in a document: how a match is decided, and where
/// one may be. A match is wholly inside one of the places, or it is none.
pub struct Search {
    pub pattern: Pattern,
    pub within: Option<Ranges>,
}

impl Search {
    /// Asked of the whole document.
    pub fn everywhere(pattern: Pattern) -> Search {
        Search { pattern, within: None }
    }

    fn whole<'a>(&'a self, text: &'a Rope) -> Option<Whole<'a>> {
        self.pattern.crosses_lines().then(|| Whole::new(&self.pattern, text))
    }

    fn places(&self, text: &Rope) -> Ranges {
        let places = self.within.clone().unwrap_or_else(|| [(0, text.len_chars())].into());
        match self.pattern.is_of_places() {
            true => places.iter().map(|&(start, end)| (start, self.pattern.end_of(text, (start, end)))).collect(),
            false => places,
        }
    }

    /// Every match, in order, at most `limit` of them. Cut short once `go` says
    /// `false`, which it must then go on saying: the list is not to be used.
    pub fn every(&self, text: &Rope, limit: usize, go: &impl Fn() -> bool) -> Vec<(usize, usize)> {
        let whole = self.whole(text);
        let mut out = Vec::new();
        for &(start, end) in self.places(text).iter() {
            let left = limit - out.len();
            out.extend(match &whole {
                Some(whole) => whole.find((start, end), start, left, go),
                None => self.pattern.find_while(text, start, end, left, go),
            });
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
        if let Some(whole) = self.whole(text) {
            let first = |least: usize| places.iter().filter(|(_, end)| *end >= least).find_map(|&place| whole.find(place, least, 1, go).first().copied());
            return first(from).or_else(|| first(0));
        }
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
        if let Some(whole) = self.whole(text) {
            // Read forwards: what ends where is not known from the right.
            let last = |upto: usize| {
                let matches = |&place| whole.find(place, 0, usize::MAX, &|| true).into_iter().rfind(|(_, end)| *end <= upto);
                places.iter().rev().filter(|(start, _)| *start <= upto).find_map(matches)
            };
            return last(from).or_else(|| last(usize::MAX));
        }
        let last = |above: usize, upto: usize| {
            places
                .iter()
                .rev()
                .filter(|(start, end)| *start <= upto && *end >= above)
                .find_map(|&(start, end)| self.pattern.last_in(text, start.max(above), end.min(upto)))
        };
        // What ends at `from` or before was just looked for.
        let above = match &self.pattern {
            Pattern::Plain(needle) => from.saturating_sub(needle.width()),
            Pattern::Regex { .. } => 0,
        };
        last(0, from).or_else(|| last(above, usize::MAX))
    }

    /// What each of `asked` becomes, or `None` for one that is not exactly a
    /// match.
    pub fn replacements_at(&self, text: &Rope, asked: &[(usize, usize)], replacement: &Replacement) -> Vec<Option<String>> {
        let places = self.places(text);
        let whole = self.whole(text);
        let is_inside = |&(start, end): &(usize, usize)| places.iter().any(|&(from, to)| from <= start && end <= to);
        let becomes = match &whole {
            Some(whole) => whole.replacements_at(asked, replacement),
            None => asked.iter().map(|&(start, end)| self.pattern.replacement_at(text, start, end, replacement)).collect(),
        };
        asked.iter().zip(becomes).map(|(at, becomes)| becomes.filter(|_| is_inside(at))).collect()
    }

    /// Every match with what it becomes. `known` is where they are, when that
    /// has been found already.
    pub fn replacements(&self, text: &Rope, known: Option<&[(usize, usize)]>, replacement: &Replacement) -> Vec<((usize, usize), String)> {
        let whole = self.whole(text);
        let of = |&place: &(usize, usize)| match &whole {
            Some(whole) => whole.replacements(place, known, replacement),
            None => self.pattern.replacements(text, place, known, replacement),
        };
        self.places(text).iter().flat_map(of).collect()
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

    /// A text with every match of a pattern replaced.
    fn replaced(text: &str, pattern: &Pattern, replacement: &Replacement) -> String {
        let mut out: Vec<char> = text.chars().collect();
        let search = Search::everywhere(pattern.clone());
        for ((start, end), becomes) in search.replacements(&Rope::from_str(text), None, replacement).into_iter().rev() {
            out.splice(start..end, becomes.chars());
        }
        out.into_iter().collect()
    }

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
        Query { text: query.into(), how: Matching { case: true, regex, ..Default::default() }, within: None }.pattern(" \n").unwrap()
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
        let word = Query { text: "a".into(), how: Matching { case: true, whole_word: true, ..Default::default() }, within: None }.pattern(" ").unwrap();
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
            replaced(line, &pattern, &pattern.replacement(typed, false))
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
        assert_eq!(replaced("ab", &plain, &plain.replacement(r"$1\n", false)), r"$1\n");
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
                assert_eq!(search.replacements_at(&text, &[at], &bar)[0].is_some(), found.contains(&at));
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

    #[test]
    fn a_letter_is_found_by_its_other_small_form() {
        let text = Rope::from_str("ΟΔΟΣ οδος οδοσ");
        for query in ["ΟΔΟΣ", "οδος", "οδοσ"] {
            assert_eq!(Needle::new(query, false, false, " ").find_in(&text, 0, usize::MAX, usize::MAX), [0, 5, 10]);
            assert_eq!(Needle::new(query, true, false, " ").find_in(&text, 0, usize::MAX, usize::MAX).len(), 1);
        }
        assert_eq!(Needle::new("ı", false, false, " ").find_in(&Rope::from_str("i I ı"), 0, usize::MAX, usize::MAX), [4]);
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
            let pattern = Query { text: query.into(), how: Matching { regex, ..Default::default() }, within: None }.pattern(" \n").unwrap();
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

    fn matching(query: &str, how: Matching) -> Search {
        Query { text: query.into(), how, within: None }.search(" \n").unwrap()
    }

    fn all(search: &Search, text: &str) -> Vec<String> {
        let rope = Rope::from_str(text);
        search.every(&rope, usize::MAX, &go).into_iter().map(|(start, end)| rope.slice(start..end).to_string()).collect()
    }

    /// Text of several lines is found however the file ends them, as it is typed.
    #[test]
    fn a_text_of_several_lines_is_found() {
        let plain = Pattern::new("a.\nB", Matching::default(), " \n").unwrap();
        assert!(plain.crosses_lines() && plain.is_in("x\r\nA.\r\nb") && plain.is_in("a.\nb"));
        assert!(!plain.is_in("ax\nb"));
        assert_eq!(replaced("a.\r\nb c", &plain, &plain.replacement("$0\ny", false)), "$0\ny c");
        assert!(!Pattern::new("a.\nB", Matching { case: true, ..Default::default() }, " \n").unwrap().is_in("a.\nb"));
    }

    /// `\n` finds a break however the file writes it, and what is found is the
    /// file's own text.
    #[test]
    fn a_pattern_crosses_lines_where_it_says_so() {
        let regex = Matching { regex: true, case: true, ..Default::default() };
        for (typed, text, found) in [
            (r"a\nb", "a\nb a\r\nb a\rb ab", vec!["a\nb", "a\r\nb", "a\rb"]),
            (r"a\r\nb", "a\nb a\r\nb", vec!["a\nb", "a\r\nb"]),
            (r"a\r?\nb", "a\n\nb a\r\nb", vec!["a\r\nb"]),
            (r"a(\r\n?|\n)b", "ab a\r\nb", vec!["a\r\nb"]),
            (r"a\\n", "a\\n a\n", vec!["a\\n"]),
            (r"\n+", "a\r\n\r\nb", vec!["\r\n\r\n"]),
            // One that is asked for by itself is the character.
            (r"\r", "a\r\nb\rc\n", vec!["\r", "\r"]),
            (r"\r(?!\n)", "a\r\nb\rc\n", vec!["\r"]),
            (r"(\r|\n)c", "a\r\nc\rc", vec!["\nc", "\rc"]),
            (r"^b$\n", "ab\nb\r\nbb\nb", vec!["b\r\n"]),
            // Without a break in it a pattern stays on its line.
            (r"a\s+b", "a\nb a b", vec!["a b"]),
            (r"[^x]+", "ab\nc", vec!["ab", "c"]),
            ("(?m)a.b", "a\nb", vec![]),
        ] {
            assert_eq!(all(&matching(typed, regex), text), found, "{typed} in {text:?}");
        }
        let lines = Matching { lines: true, ..regex };
        assert_eq!(all(&matching(r"a\s+b", lines), "a\r\n b a b"), ["a\r\n b", "a b"]);
        assert_eq!(all(&matching(r"(?m)a.b", lines), "a\nb"), ["a\nb"]);
        assert_eq!(all(&matching(r"a.b", lines), "a\nb"), [""; 0], "a dot is not a break until it is told to be");
        assert!(matching(r"a\nb", regex).pattern.is_in("x\r\na\r\nb"));
        assert!(!matching(r"a\nb", regex).pattern.is_in("ab"));
    }

    /// A letter is found by any of its accents, typed either way and written
    /// either way, and what is around a match stays out of it.
    #[test]
    fn accents_need_not_count() {
        let how = Matching { any_accent: true, ..Default::default() };
        let text = "cafe Caf\u{e9} CAFE\u{301}s c\u{e2}fe\u{300}\u{301} ca\u{303}n";
        let every = ["cafe", "Caf\u{e9}", "CAFE\u{301}", "c\u{e2}fe\u{300}\u{301}"];
        for query in ["cafe", "caf\u{e9}", "cafe\u{301}"] {
            assert_eq!(all(&matching(query, how), text), every);
        }
        assert_eq!(all(&matching("cafe", Matching { case: true, ..how }), text), ["cafe", every[3]]);
        assert_eq!(all(&matching("cafe", Matching { whole_word: true, ..how }), text), ["cafe", every[1], every[3]]);
        assert_eq!(all(&matching("cafe", Default::default()), text), ["cafe", "CAFE"]);
        // Text is still only text, and so is what replaces it.
        let dots = matching("e.(", how);
        assert_eq!(all(&dots, "\u{e9}.( ea("), ["\u{e9}.("]);
        assert_eq!(replaced("\u{e9}.(", &dots.pattern, &dots.pattern.replacement(r"$0\n", false)), r"$0\n");
        // A group holds what the text says, not what it was read as.
        let word = matching(r"(\w+)=(\w+)", Matching { regex: true, ..how });
        assert_eq!(replaced("\u{f1}u=\u{e9}a", &word.pattern, &word.pattern.replacement("$2=$1", false)), "\u{e9}a=\u{f1}u");
    }

    #[test]
    fn a_replacement_across_lines_keeps_the_text_of_its_groups() {
        let pairs = matching(r"(\w)\n(\w)", Matching { regex: true, ..Default::default() });
        assert_eq!(replaced("a\r\nb c\nd", &pairs.pattern, &pairs.pattern.replacement("$2$1", false)), "ba dc");
        let whole = matching(r"a\nb", Matching { regex: true, ..Default::default() });
        assert_eq!(replaced("A\r\nB", &whole.pattern, &whole.pattern.replacement("<$0>x", true)), "<A\r\nB>X");
    }

    /// Text looked for as a pattern that crosses lines, against reading the
    /// text a character at a time: listed, stepped to and replaced.
    #[test]
    fn matches_across_lines_are_the_plain_meaning_of_them() {
        const PARTS: &[&str] = &["a", "b", "\u{e9}", "e\u{301}", "e", "\n", "\r\n", "\r", " ", "\u{1f600}"];
        let mut roll = crate::testing::dice(41);
        for round in 0..1500 {
            let mut some = |most: usize| -> Vec<&str> { (0..1 + roll(most)).map(|_| PARTS[roll(PARTS.len())]).collect() };
            let (mut parts, asked) = (some(24), some(3));
            // Now and then a long one.
            let filler = "x".repeat(70_000);
            if round % 300 == 0 {
                parts.insert(parts.len() / 2, &filler);
            }
            let any_accent = round % 2 == 0;
            // What each part is read as; a mark goes with the letter before it.
            let read = |part: &str| match part {
                "\r\n" | "\r" => "\n".to_string(),
                "\u{e9}" | "e\u{301}" if any_accent => "e".to_string(),
                part => part.to_string(),
            };
            let typed: String = asked.iter().map(|part| if read(part) == "\n" { r"\n".to_string() } else { part.to_string() }).collect();
            let text: String = parts.concat();
            // Two halves of one break, made of two parts.
            if parts.windows(2).any(|two| two == ["\r", "\n"]) {
                continue;
            }
            let (wanted, had): (Vec<String>, Vec<String>) = (asked.iter().map(|p| read(p)).collect(), parts.iter().map(|p| read(p)).collect());
            let widths: Vec<usize> = parts.iter().map(|part| part.chars().count()).collect();
            let start_of = |part: usize| widths[..part].iter().sum::<usize>();
            let (mut slow, mut at) = (Vec::new(), 0);
            while at + wanted.len() <= had.len() {
                match had[at..at + wanted.len()] == wanted[..] {
                    true => {
                        slow.push((start_of(at), start_of(at + wanted.len())));
                        at += wanted.len();
                    }
                    false => at += 1,
                }
            }
            // Without the accents folded, a lone `e` is also what a mark is on.
            if !any_accent && asked.last() == Some(&"e") && parts.contains(&"e\u{301}") {
                continue;
            }
            let how = Matching { regex: true, case: true, lines: true, any_accent, ..Default::default() };
            let search = matching(&typed, how);
            let rope = Rope::from_str(&text);
            let said = format!("{typed:?} in {:?}", text.replace(&filler, "[..]"));
            assert_eq!(search.every(&rope, usize::MAX, &go), slow, "{said}");
            assert_eq!(search.pattern.is_in(&text), !slow.is_empty(), "{said}");
            let becomes = search.pattern.replacement("<$0>", false);
            for known in [None, Some(slow.as_slice())] {
                let all = search.replacements(&rope, known, &becomes);
                let expected: Vec<_> = slow.iter().map(|&(start, end)| ((start, end), format!("<{}>", rope.slice(start..end)))).collect();
                assert_eq!(all, expected, "{said}");
            }
            for from in (0..=rope.len_chars()).step_by(1 + rope.len_chars() / 30) {
                assert_eq!(search.next(&rope, from, &go), step_among(&slow, from, true), "{said} from {from}");
                assert_eq!(search.previous(&rope, from), step_among(&slow, from, false), "{said} before {from}");
            }
        }
    }

    /// A match in some places of a text across lines stays in one of them.
    #[test]
    fn matches_across_lines_stay_in_the_places_searched() {
        let text = Rope::from_str("a\nb\na\nb\na\nb\n");
        let how = Matching { regex: true, ..Default::default() };
        let search = Search { within: Some([(0, 6), (8, 12)].into()), ..matching(r"a\nb", how) };
        assert_eq!(search.every(&text, usize::MAX, &go), [(0, 3), (8, 11)]);
        assert_eq!(search.next(&text, 1, &go), Some((8, 11)));
        assert_eq!(search.previous(&text, 8), Some((0, 3)));
        let becomes = search.pattern.replacement("x", false);
        assert_eq!(search.replacements(&text, None, &becomes).len(), 2);
        assert_eq!(search.replacements_at(&text, &[(4, 7), (0, 3), (0, 2)], &becomes), [None, Some("x".into()), None]);
    }

    #[test]
    fn a_replacement_keeps_the_rest_of_the_line() {
        let plain = Pattern::new("needle", Matching::default(), " ").unwrap();
        assert_eq!(replaced("Needle and needle", &plain, &plain.replacement("pin", true)), "Pin and pin");
        assert_eq!(replaced("nothing", &plain, &plain.replacement("pin", false)), "nothing");
    }

    /// Spans are characters, whatever the bytes are.
    #[test]
    fn a_regex_matches_and_replaces_with_its_groups() {
        let how = Matching { regex: true, case: true, ..Default::default() };
        let regex = Pattern::new(r"(\w+)=(\d+)", how, " ").unwrap();
        assert_eq!(regex.spans_from("é a=1 b=22", 0), [(2, 5), (6, 10)]);
        assert_eq!(replaced("a=1 b=22", &regex, &regex.replacement("$2=\\1", false)), "1=a 22=b");
        let words = Pattern::new("ne+dle", Matching { regex: true, whole_word: true, ..Default::default() }, " ").unwrap();
        assert_eq!(words.spans_from("NEEDLE needles needle", 0), [(0, 6), (15, 21)]);
        assert!(Pattern::new("(", how, " ").is_err());
    }

    /// A whole word is found whichever of its choices the pattern names first.
    #[test]
    fn a_choice_does_not_hide_a_whole_word() {
        for lines in [false, true] {
            let how = Matching { whole_word: true, regex: true, lines, case: true, ..Default::default() };
            let found = |query: &str, text: &str| Pattern::new(query, how, ".-(").unwrap().find_in(&Rope::from_str(text), 0, usize::MAX, usize::MAX);
            assert_eq!(found("fig|figtree", "figtree fig figs x.figtree"), [(0, 7), (8, 11), (19, 26)]);
            assert_eq!(found("(p)(?:e|ear)", "pear pe pea"), [(0, 4), (5, 7)]);
            assert_eq!(found("é|éa", "éa-é éab"), [(0, 2), (3, 4)]);
            let pattern = Pattern::new("(fig)|(figtree)", how, " ").unwrap();
            assert_eq!(replaced("figtree fig", &pattern, &pattern.replacement("<$1$2>", false)), "<figtree> <fig>");
        }
    }

    /// Capitals and small letters, for the rest or for one letter.
    #[test]
    fn a_replacement_says_how_its_letters_are_written() {
        let pattern = Pattern::new(r"(\w+) (\w+)", Matching { regex: true, ..Default::default() }, "").unwrap();
        let of = |with: &str| replaced("green pEAR", &pattern, &pattern.replacement(with, false));
        assert_eq!(of(r"\U$1\E $2"), "GREEN pEAR");
        assert_eq!(of(r"\u$1 \L\u$2!X"), "Green Pear!x");
        assert_eq!(of(r"\U\l$1 x\E x"), "gREEN X x");
        assert_eq!(of(r"\\U$1"), r"\Ugreen");
    }

    #[test]
    fn a_pattern_of_places_is_known_from_one_that_may_take_text() {
        for places in ["^", "$", "^$", r"\b", "(?=x)", "(?<!a[)]b)$", "(?i)^", "(^|$)", r"(?:\b)(?!\d{2})", "(?<name>^)", "(?#a note)^"] {
            assert!(is_of_places(places), "{places}");
        }
        for text in ["a*", "^a?", "x|^", r"\s*$", "[]^]", "(?:^x)", r"\^", "(a)", "", "()", "a{0}", r"^\K", "{"] {
            assert!(!is_of_places(text), "{text}");
        }
    }

    /// Where in a replacement its groups and escapes are, but no group the
    /// pattern has not.
    #[test]
    fn a_replacement_says_what_in_it_is_not_text() {
        let marks = |query: &str, regex: bool, typed: &str| -> Vec<(String, bool)> {
            pattern(query, regex).replacement_marks(typed).into_iter().map(|(at, is_group)| (typed[at].to_string(), is_group)).collect()
        };
        let said = |marks: &[(&str, bool)]| marks.iter().map(|(text, is_group)| (text.to_string(), *is_group)).collect::<Vec<_>>();
        assert_eq!(marks("(a)(?<x>b)", true, r"\u$1 é ${x}\n$0 $$ \2"), said(&[(r"\u", false), ("$1", true), ("${x}", true), (r"\n", false), ("$0", true), ("$$", false), (r"\2", true)]));
        let named = marks("(?<k>a)", true, "$1${k}${other}$9");
        assert_eq!(named, said(&[("$1", true), ("${k}", true)]));
        assert_eq!(marks("(a)", false, r"$1\n"), []);
    }
}
