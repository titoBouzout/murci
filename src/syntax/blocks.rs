//! Where a block starts and ends by what its text is, which folds what the
//! indentation says nothing about: what is under a heading, a string of many lines.
//!
//! A language says which tokens open and close one in the `foldScopes` of its
//! `.tmPreferences`. Read from the scopes a pass of the colourer leaves, so a
//! window of lines costs a window of lines.

use std::ops::Range;

use ropey::Rope;
use rustc_hash::FxHashMap;
use syntect::highlighting::ScopeSelector;
use syntect::parsing::Scope;

use super::sublime::selectors;
use super::Span;

/// What opens a block and what closes it, as scope selectors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pair {
    pub begin: String,
    pub end: String,
}

impl Pair {
    /// A heading to the next, for a language that names no blocks of its own.
    pub fn heading() -> Pair {
        Pair { begin: "markup.heading".into(), end: "markup.heading".into() }
    }
}

/// What one token does to the blocks around it: a bit for each [`Pair`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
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

/// The pairs of one language, asked about scope stacks.
pub struct Marker {
    begins: Vec<Vec<ScopeSelector>>,
    ends: Vec<Vec<ScopeSelector>>,
    known: FxHashMap<Box<[Scope]>, Marks>,
}

impl Marker {
    pub fn new(pairs: &[Pair]) -> Marker {
        let pairs = &pairs[..pairs.len().min(u32::BITS as usize)];
        Marker {
            begins: pairs.iter().map(|pair| selectors(&pair.begin)).collect(),
            ends: pairs.iter().map(|pair| selectors(&pair.end)).collect(),
            known: FxHashMap::default(),
        }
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
        let mut marks = Marks { opens: bits(&self.begins), closes: bits(&self.ends), level: None };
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
    pair: u32,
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
        for pair in (0..u32::BITS).filter(|pair| marks.closes & 1 << pair != 0) {
            while let Some(at) = self.open.iter().rposition(|open| open.pair == pair) {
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
        for pair in (0..u32::BITS).filter(|pair| marks.opens & 1 << pair != 0) {
            let nth = if self.last.0 == line { self.last.1 } else { 0 };
            self.last = (line, nth + 1);
            self.open.push(Open { line, nth, pair, level: marks.level });
        }
    }

    pub fn innermost(&self) -> Option<Open> {
        self.open.last().copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = Open> {
        self.open.iter().copied()
    }
}

/// How many blank lines under a line are looked past for what it could hide.
const BLANKS: usize = 1024;

fn is_blank(text: &Rope, line: usize) -> bool {
    text.line(line).chars().all(char::is_whitespace)
}

fn hides(text: &Rope, lines: Range<usize>) -> bool {
    lines.take(BLANKS).any(|line| !is_blank(text, line))
}

/// The last line of a block that opens on `head` and is over on `end`: the one
/// that closes it stays on screen, and so do the blank lines before it.
pub fn last_line(text: &Rope, head: usize, end: usize) -> Option<usize> {
    (head + 1..end).rev().find(|line| !is_blank(text, *line))
}

/// The lines of a window that open a block with something in it, ascending.
pub fn heads(marker: &mut Marker, first: usize, lines: &[Box<[Span]>], stacks: &[Box<[Scope]>], text: &Rope) -> Vec<usize> {
    let mut blocks = Blocks::default();
    let mut heads = Vec::new();
    for (line, marks) in marker.read(first, lines, stacks) {
        blocks.read(line, marks, |open| {
            if hides(text, open.line + 1..line) {
                heads.push(open.line);
            }
        });
    }
    let below = blocks.iter().map(|open| open.line).filter(|line| hides(text, line + 1..text.len_lines()));
    heads.extend(below);
    heads.sort_unstable();
    heads.dedup();
    heads
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stack(scopes: &str) -> Vec<Scope> {
        scopes.split(' ').map(|scope| Scope::new(scope).unwrap()).collect()
    }

    /// The blocks tokens make, each the line it opens on and the one that closes it.
    fn blocks(pair: Pair, tokens: &[(usize, &str)]) -> Vec<(usize, Option<usize>)> {
        let mut marker = Marker::new(&[pair]);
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
        let pair = Pair { begin: "punctuation.begin".into(), end: "punctuation.end".into() };
        let tokens = [(0, "source punctuation.begin"), (1, "source punctuation.begin"), (2, "source punctuation.end"), (4, "source punctuation.end")];
        assert_eq!(blocks(pair.clone(), &tokens), [(0, Some(4)), (1, Some(2))]);
        assert_eq!(blocks(pair, &tokens[2..]), []);
    }

    /// One further in is inside; one as far out or farther ends it.
    #[test]
    fn a_heading_holds_the_ones_under_it() {
        let numbered = [(0, "text markup.heading.1.x"), (3, "text markup.heading.2.x"), (5, "text markup.heading.level.3.x"), (7, "text markup.heading.2.x"), (9, "text markup.heading.1.x")];
        let expected = [(0, Some(9)), (3, Some(7)), (5, Some(7)), (7, Some(9)), (9, None)];
        assert_eq!(blocks(Pair::heading(), &numbered), expected);
        let plain = [(0, "text markup.heading.x"), (4, "text markup.heading.x")];
        assert_eq!(blocks(Pair::heading(), &plain), [(0, Some(4)), (4, None)]);
    }

    #[test]
    fn the_line_that_closes_and_the_blank_ones_before_it_stay() {
        let text = Rope::from_str("{\na\n\n}\n{\n\n}\n");
        assert_eq!((last_line(&text, 0, 3), last_line(&text, 4, 6)), (Some(1), None));
        assert_eq!((hides(&text, 1..3), hides(&text, 5..6)), (true, false));
    }
}
