//! Where a block starts and ends by what its text is, which folds what the
//! indentation says nothing about: what is under a heading, a string of many lines.
//!
//! A language says which tokens open and close one in the `foldScopes` of its
//! `.tmPreferences`, and text is read by those of the language it is in, one
//! embedded in another included. Read from the scopes a pass of the colourer leaves, so a
//! window of lines costs a window of lines.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use ropey::Rope;
use rustc_hash::FxHashMap;
use syntect::highlighting::{ScopeSelector, ScopeSelectors};
use syntect::parsing::{Metadata, Scope};

use super::sublime::selectors;
use super::Span;

/// The most pairs a language can have: one bit of [`Marks`] each.
const PAIRS: usize = u32::BITS as usize;

/// What opens a block and what closes it in one language.
struct Rules {
    /// `None` for text no other rules are about.
    language: Option<ScopeSelectors>,
    written: Vec<(String, String)>,
    /// What is `written`, read when text of the language is first met: a set has
    /// hundreds of them, and is loaded before anything can be coloured.
    read: OnceLock<Pairs>,
}

struct Pairs {
    begins: Vec<Vec<ScopeSelector>>,
    ends: Vec<Vec<ScopeSelector>>,
}

impl Rules {
    fn new<'a>(language: Option<ScopeSelectors>, pairs: impl Iterator<Item = (&'a str, &'a str)>) -> Rules {
        let written = pairs.take(PAIRS).map(|(begin, end)| (begin.to_owned(), end.to_owned())).collect();
        Rules { language, written, read: OnceLock::new() }
    }

    fn pairs(&self) -> &Pairs {
        self.read.get_or_init(|| {
            let (begins, ends) = self.written.iter().map(|(begin, end)| (selectors(begin), selectors(end))).unzip();
            Pairs { begins, ends }
        })
    }

    /// A heading to the next, for a language that names no blocks of its own.
    fn of_headings() -> Rules {
        Rules::new(None, std::iter::once(("markup.heading", "markup.heading")))
    }
}

/// The rules of every language there is.
pub struct AllRules(Vec<Rules>);

impl AllRules {
    pub fn of(metadata: &Metadata) -> AllRules {
        let sets = metadata.scoped_metadata.iter().filter(|set| !set.selector_string.trim().is_empty());
        let named = sets.filter_map(|set| {
            let pairs = set.items.fold_scopes.as_ref()?.iter().map(|pair| (pair.begin.as_str(), pair.end.as_str()));
            Some(Rules::new(Some(set.selector.clone()), pairs))
        });
        AllRules(std::iter::once(Rules::of_headings()).chain(named).collect())
    }

    /// Which are about the text under `stack`: those of the language embedded
    /// there, as the selector matching deepest is the one of the innermost.
    fn at(&self, stack: &[Scope]) -> usize {
        let power = |rules: &Rules| rules.language.as_ref()?.does_match(stack);
        // Of two that match equally the first, the user's being before ours.
        let matching = self.0.iter().enumerate().filter_map(|(at, rules)| Some((power(rules)?, std::cmp::Reverse(at))));
        matching.max().map_or(0, |(_, std::cmp::Reverse(at))| at)
    }
}

/// What one token does to the blocks around it: a bit for each pair of its language.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// Whose pairs: a bracket of a script closes none of the page it is in.
    language: usize,
    opens: u32,
    closes: u32,
    /// The number of the heading it is in: one holds those numbered higher.
    level: Option<u32>,
}

impl Marks {
    fn is_none(self) -> bool {
        self.opens | self.closes == 0
    }
}

/// Stacks remembered before they are forgotten, a bound for a long session.
const REMEMBERED: usize = 4096;

/// The rules, asked about the scope stacks of one document.
pub struct Marker {
    rules: Arc<AllRules>,
    known: FxHashMap<Box<[Scope]>, Marks>,
}

impl Marker {
    pub fn new(rules: Arc<AllRules>) -> Marker {
        Marker { rules, known: FxHashMap::default() }
    }

    /// Whether a stack opens or closes anything.
    pub fn marks(&mut self, stack: &[Scope]) -> bool {
        !self.of(stack).is_none()
    }

    fn of(&mut self, stack: &[Scope]) -> Marks {
        if let Some(marks) = self.known.get(stack) {
            return *marks;
        }
        let bits = |each: &[Vec<ScopeSelector>]| {
            let hit = |any: &Vec<ScopeSelector>| any.iter().any(|selector| selector.does_match(stack).is_some());
            each.iter().enumerate().fold(0, |bits, (at, any)| bits | u32::from(hit(any)) << at)
        };
        let language = self.rules.at(stack);
        let rules = self.rules.0[language].pairs();
        let mut marks = Marks { language, opens: bits(&rules.begins), closes: bits(&rules.ends), level: None };
        if !marks.is_none() {
            marks.level = level(stack);
        }
        if self.known.len() >= REMEMBERED {
            self.known.clear();
        }
        self.known.insert(stack.into(), marks);
        marks
    }

    /// What the tokens of these lines do, the ones that do nothing left out.
    pub fn read(&mut self, first: usize, lines: &[Box<[Span]>], stacks: &[Box<[Scope]>]) -> Vec<(usize, Marks)> {
        let marks: Vec<Marks> = stacks.iter().map(|stack| self.of(stack)).collect();
        let tokens = lines.iter().enumerate().flat_map(|(at, spans)| spans.iter().map(move |span| (first + at, span)));
        tokens.map(|(line, span)| (line, marks[span.scope as usize])).filter(|(_, marks)| !marks.is_none()).collect()
    }
}

/// The number in `markup.heading.2`, which AsciiDoc writes `markup.heading.level.2`.
fn level(stack: &[Scope]) -> Option<u32> {
    let numbered = |scope: &Scope| {
        let name = scope.build_string();
        let rest = name.strip_prefix("markup.heading.")?;
        rest.strip_prefix("level.").unwrap_or(rest).split('.').next()?.parse().ok()
    };
    stack.iter().rev().find_map(numbered)
}

/// A block whose end has not been read.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Open {
    pub line: usize,
    /// Which of the ones its line opens.
    nth: usize,
    language: usize,
    pair: usize,
    level: Option<u32>,
}

/// The blocks open at a place in the text, outermost first.
#[derive(Default)]
pub struct Blocks {
    open: Vec<Open>,
    /// Where the last one opened, and how many had been on that line.
    last: (usize, usize),
}

impl Blocks {
    /// Go on over one token. `closed` is told each block that ends at it.
    pub fn read(&mut self, line: usize, marks: Marks, mut closed: impl FnMut(Open)) {
        for pair in (0..PAIRS).filter(|pair| marks.closes & 1 << pair != 0) {
            while let Some(at) = self.open.iter().rposition(|open| (open.language, open.pair) == (marks.language, pair)) {
                let level = self.open[at].level;
                if matches!((marks.level, level), (Some(this), Some(open)) if this > open) {
                    break;
                }
                closed(self.open.remove(at));
                // A heading ends every one it is not inside; a bracket, its own.
                if marks.level.is_none() || level.is_none() {
                    break;
                }
            }
        }
        for pair in (0..PAIRS).filter(|pair| marks.opens & 1 << pair != 0) {
            let nth = if self.last.0 == line { self.last.1 } else { 0 };
            self.last = (line, nth + 1);
            self.open.push(Open { line, nth, language: marks.language, pair, level: marks.level });
        }
    }

    /// Outermost first.
    pub fn iter(&self) -> impl Iterator<Item = Open> {
        self.open.iter().copied()
    }
}

/// How many blank lines under a line are looked past for what it could hide.
const BLANKS: usize = 1024;

fn is_blank(text: &Rope, line: usize) -> bool {
    text.line(line).chars().all(char::is_whitespace)
}

/// The last line of a block that opens on `head` and is over on `end`: the one
/// that closes it stays on screen, and so do the blank lines before it.
pub fn last_line(text: &Rope, head: usize, end: usize) -> Option<usize> {
    (head + 1..end).rev().find(|line| !is_blank(text, *line))
}

/// How far in each line of a window starts, in characters; none for a blank one.
/// Read in one go, since a rope takes longest to find a line.
pub fn starts(text: &Rope, first: usize, count: usize) -> Vec<Option<u32>> {
    let start = |line: ropey::RopeSlice<'_>| line.chars().position(|c| !c.is_whitespace()).map(|at| at as u32);
    text.lines_at(first.min(text.len_lines())).take(count).map(start).collect()
}

/// The lines of a window that open a block with something in it, ascending.
/// `starts` says where each of them does.
pub fn heads(marker: &mut Marker, first: usize, lines: &[Box<[Span]>], stacks: &[Box<[Scope]>], text: &Rope, starts: &[Option<u32>]) -> Vec<usize> {
    let hides = |range: Range<usize>| {
        range.take(BLANKS).any(|line| match starts.get(line - first) {
            Some(start) => start.is_some(),
            None => !is_blank(text, line),
        })
    };
    let mut blocks = Blocks::default();
    let mut heads = Vec::new();
    for (line, marks) in marker.read(first, lines, stacks) {
        blocks.read(line, marks, |open| {
            if hides(open.line + 1..line) {
                heads.push(open.line);
            }
        });
    }
    let below = blocks.iter().map(|open| open.line).filter(|line| hides(line + 1..text.len_lines()));
    heads.extend(below);
    heads.sort_unstable();
    heads.dedup();
    heads
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loading a set reads the rules of no language, and meeting one its own.
    #[test]
    fn a_language_is_read_when_it_is_met() {
        let selector = |scope: &str| Some(ScopeSelectors { selectors: selectors(scope) });
        let rules = |scope: &str| Rules::new(selector(scope), std::iter::once(("punctuation.begin", "punctuation.end")));
        let mut marker = Marker::new(Arc::new(AllRules(vec![Rules::of_headings(), rules("source.a"), rules("source.b")])));
        let read = |marker: &Marker| marker.rules.0.iter().map(|rules| rules.read.get().is_some()).collect::<Vec<_>>();
        assert_eq!(read(&marker), [false; 3]);
        assert!(marker.marks(&stack("source.b punctuation.begin")));
        assert_eq!(read(&marker), [false, false, true]);
    }

    fn stack(scopes: &str) -> Vec<Scope> {
        scopes.split(' ').map(|scope| Scope::new(scope).unwrap()).collect()
    }

    /// The blocks tokens make, each the line it opens on and the one that closes it.
    fn blocks(rules: Vec<Rules>, tokens: &[(usize, &str)]) -> Vec<(usize, Option<usize>)> {
        let mut marker = Marker::new(Arc::new(AllRules(rules)));
        let mut blocks = Blocks::default();
        let mut found = Vec::new();
        for (line, scopes) in tokens {
            blocks.read(*line, marker.of(&stack(scopes)), |open| found.push((open.line, Some(*line))));
        }
        found.extend(blocks.iter().map(|open| (open.line, None)));
        found.sort_unstable();
        found
    }

    #[test]
    fn a_bracket_closes_its_own() {
        let rules = || vec![Rules::new(None, std::iter::once(("punctuation.begin", "punctuation.end")))];
        let tokens = [(0, "source punctuation.begin"), (1, "source punctuation.begin"), (2, "source punctuation.end"), (4, "source punctuation.end")];
        assert_eq!(blocks(rules(), &tokens), [(0, Some(4)), (1, Some(2))]);
        assert_eq!(blocks(rules(), &tokens[2..]), []);
    }

    /// One further in is inside; one as far out or farther ends it.
    #[test]
    fn a_heading_holds_the_ones_under_it() {
        let numbered = [(0, "text markup.heading.1.x"), (3, "text markup.heading.2.x"), (5, "text markup.heading.level.3.x"), (7, "text markup.heading.2.x"), (9, "text markup.heading.1.x")];
        let expected = [(0, Some(9)), (3, Some(7)), (5, Some(7)), (7, Some(9)), (9, None)];
        assert_eq!(blocks(vec![Rules::of_headings()], &numbered), expected);
        let plain = [(0, "text markup.heading.x"), (4, "text markup.heading.x")];
        assert_eq!(blocks(vec![Rules::of_headings()], &plain), [(0, Some(4)), (4, None)]);
    }

    /// The innermost language says what a token does, and to its own blocks.
    #[test]
    fn an_embedded_language_has_blocks_of_its_own() {
        let language = |scope: &str| {
            let pair = std::iter::once(("punctuation.begin", "punctuation.end"));
            Rules::new(Some(scope.parse().unwrap()), pair)
        };
        let rules = vec![Rules::of_headings(), language("source.js"), language("text.page")];
        let tokens = [(0, "text.page punctuation.begin"), (1, "text.page source.js punctuation.begin"), (2, "text.page punctuation.end"), (3, "text.page source.js punctuation.end")];
        assert_eq!(blocks(rules, &tokens), [(0, Some(2)), (1, Some(3))]);
    }

    #[test]
    fn the_line_that_closes_and_the_blank_ones_before_it_stay() {
        let text = Rope::from_str("{\na\n\n}\n{\n\n}\n");
        assert_eq!((last_line(&text, 0, 3), last_line(&text, 4, 6)), (Some(1), None));
        assert_eq!(starts(&text, 1, 5), [Some(0), None, Some(0), Some(0), None]);
    }
}
