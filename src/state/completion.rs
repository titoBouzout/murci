//! The list of what could be typed here, while it is up.
//!
//! One session per window, hanging off the view it was asked in, holding the
//! rows a server sent and the order the typed prefix puts them in. It is *not*
//! a popup: a popup is a view, with a rope and carets behind it (see
//! [`crate::state::popup`]), and this is a list of names with nothing to edit
//! in it. The keyboard stays in the document — which is the whole point, since
//! the way to narrow this list is to carry on typing into the text underneath.
//!
//! Three things keep it cheap, and they are the three the editor asks of
//! anything derived:
//!
//! - **The prefix is never stored.** It is the text between `start` and the
//!   caret, read from the rope when it is wanted. A copy would be a second
//!   idea of what has been typed, and the first frame it disagreed the list
//!   would be answering about something the user cannot see.
//! - **The order is computed when the text changes, never per frame.** Scoring
//!   is proportional to the rows the server sent, which is the answer's size
//!   and not the project's; the *drawing* is proportional to the rows on
//!   screen (`ui::completion` builds only those).
//! - **A stale session draws nothing.** `AppState::completions` hands one out
//!   only while the document version and the caret are still the ones it was
//!   filtered for, so a caret moved by an arrow key or a click takes the list
//!   down on the same frame rather than a frame later.

use std::collections::HashMap;

use crate::state::document::DocId;
use crate::state::tab::TabId;
use crate::workers::lsp::{Completion, Key, Span};

/// The list a view has up, and where it is being typed.
pub struct Session {
    /// The view being typed into. A completion belongs to the text it is going
    /// into, not to the window: a popup is an editor too, and a list opened in
    /// one must not type into the tab behind it.
    pub view: TabId,
    pub doc: DocId,
    /// The question these rows answer, put to every server that could.
    pub round: u64,
    /// What each of them said, in the order they are asked.
    pub parts: Vec<Part>,
    /// What the rows replace, each by what the server said of it (`over`): one
    /// for nearly every list, and more where TypeScript has a name that needs
    /// brackets take the dot before it.
    pub runs: Vec<Run>,
    /// Every row they sent, in the order of `parts` and then theirs.
    pub items: Vec<Completion>,
    /// Indices into `items`, best match first: what is actually on screen.
    /// Recomputed by [`Session::refilter`] when the text changes.
    pub shown: Vec<u32>,
    /// Which of `shown` is in force, as a position in that list.
    pub selected: usize,
    /// The document version and the caret `shown` was computed for. Anything
    /// else on screen means the list is about text that is no longer there,
    /// and it is dropped rather than drawn.
    pub version: u64,
    pub at: usize,
    /// The caret the server answered about: it was told of what is typed up to
    /// there, and may have left out the names that do not go on from it.
    pub answered_at: usize,
    /// The page about each row rested on so far, by its place in `items`: a
    /// view like a popup's, or none where there is nothing to say. They go when
    /// the list does.
    pub described: HashMap<usize, Option<TabId>>,
}

/// One server's answer.
pub struct Part {
    /// The request it answers, which is what the rest of a row is asked for by.
    pub answer: u64,
    pub by: Key,
    /// How many rows it has.
    pub rows: usize,
    /// It said its list was partial (`isIncomplete`): it wants asking again as
    /// more is typed, rather than the rows being narrowed here.
    pub incomplete: bool,
    /// What accepts a row that does not say for itself, where the list did.
    pub commits: Option<Vec<char>>,
}

/// What a row replaces, up to the caret and past it.
pub struct Run {
    pub over: Option<Span>,
    /// Where it begins: what the server said, else the start of the word the
    /// caret was in.
    pub start: usize,
    /// What is after the caret that goes too: the end of a string the server
    /// writes whole. The text and not its length, so that what has been typed
    /// over or taken out since is not taken for it.
    pub tail: String,
}

impl Session {
    /// The run a row replaces.
    pub fn run(&self, item: &Completion) -> Option<&Run> {
        self.runs.iter().find(|run| run.over == item.over)
    }

    /// Where the names line up under what is typed: the shortest of the runs,
    /// which is the word where there are several.
    pub fn start(&self) -> usize {
        self.runs.iter().map(|run| run.start).max().unwrap_or(self.at)
    }

    /// The place in `parts` of whose row this is.
    fn whose(&self, index: usize) -> usize {
        let ends = self.parts.iter().scan(0, |end, part| {
            *end += part.rows;
            Some(*end)
        });
        ends.take_while(|end| *end <= index).count()
    }

    /// The answer a row was in.
    pub fn part_of(&self, index: usize) -> Option<&Part> {
        self.parts.get(self.whose(index))
    }

    /// Where a row is, by the answer it was in and its place there.
    pub fn row_of(&self, answer: u64, sent: usize) -> Option<usize> {
        let at = self.parts.iter().position(|part| part.answer == answer)?;
        let before = self.rows_before(at);
        let rows = self.items.get(before..before + self.parts[at].rows)?;
        Some(before + rows.iter().position(|item| item.index == sent)?)
    }

    fn rows_before(&self, part: usize) -> usize {
        self.parts[..part].iter().map(|part| part.rows).sum()
    }

    pub fn incomplete(&self) -> bool {
        self.parts.iter().any(|part| part.incomplete)
    }

    /// Put another server's answer with the others, `at` its place among them.
    pub fn add(&mut self, at: usize, part: Part, items: Vec<Completion>, runs: Vec<Run>) {
        let before = self.rows_before(at);
        let moved = |(row, page)| (if row < before { row } else { row + part.rows }, page);
        self.described = std::mem::take(&mut self.described).into_iter().map(moved).collect();
        self.parts.insert(at, part);
        self.items.splice(before..before, items);
        for run in runs {
            if !self.runs.iter().any(|had| had.over == run.over) {
                self.runs.push(run);
            }
        }
    }

    /// Put the rows the prefix matches in front, best first.
    ///
    /// Cost is one pass over the rows the server sent plus a sort of the ones
    /// that matched — paid when the text changes, which is a keystroke, and
    /// never on a frame that merely draws.
    /// `typed` is the text from a place to the caret.
    pub fn refilter(&mut self, typed: impl Fn(usize) -> String) {
        let prefixes: Vec<(Option<Span>, String)> = self.runs.iter().map(|run| (run.over, typed(run.start))).collect();
        let prefix_of = |item: &Completion| prefixes.iter().find(|(over, _)| *over == item.over).map_or("", |(_, prefix)| prefix.as_str());
        let mut matched: Vec<(i32, u32)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| score(prefix_of(item), &item.filter).map(|s| (s, index as u32)))
            .collect();
        // Our score first, then the server's own order (`sortText`), then the
        // order it listed them in. The middle one is doing real work: it is
        // how rust-analyzer floats the field you meant above thirty trait
        // methods that match the same three letters, and it knows things about
        // the position that no scoring of the names can.
        matched.sort_by(|(a_score, a), (b_score, b)| {
            b_score
                .cmp(a_score)
                // What one server sorts by says nothing of another's.
                .then_with(|| if self.parts.len() > 1 { self.whose(*a as usize).cmp(&self.whose(*b as usize)) } else { std::cmp::Ordering::Equal })
                .then_with(|| self.items[*a as usize].sort.cmp(&self.items[*b as usize].sort))
                .then(a.cmp(b))
        });
        self.shown = matched.into_iter().map(|(_, index)| index).collect();
        // The list opens on the server's own pick when it named one and the
        // prefix has not yet said otherwise — `preselect` is a server saying
        // "this is the one", and it is right about the position more often
        // than a score over the names can be.
        self.selected = match prefixes.iter().any(|(_, prefix)| prefix.is_empty()) {
            true => self
                .shown
                .iter()
                .position(|i| self.items[*i as usize].preselect)
                .unwrap_or(0),
            false => 0,
        };
    }

    /// The row in force, if there is one.
    pub fn item(&self) -> Option<&Completion> {
        self.items.get(self.picked()?)
    }

    /// Its place in `items`.
    pub fn picked(&self) -> Option<usize> {
        self.shown.get(self.selected).map(|index| *index as usize)
    }

    /// The page about the row in force, if it has one.
    pub fn page(&self) -> Option<TabId> {
        *self.described.get(&self.picked()?)?
    }

    pub fn pages(&self) -> impl Iterator<Item = TabId> + '_ {
        self.described.values().filter_map(|page| *page)
    }

    /// Walk the list, wrapping — a list you can fall off the end of is one you
    /// have to look at to use.
    pub fn move_by(&mut self, by: isize) {
        if self.shown.is_empty() {
            return;
        }
        let count = self.shown.len() as isize;
        let at = self.selected.min(self.shown.len() - 1) as isize;
        self.selected = (at + by).rem_euclid(count) as usize;
    }
}

/// How well `prefix` matches a name, or `None` when it does not match at all.
///
/// A prefix is what somebody typed towards a name they already half know, so
/// this is not the palette's scorer with different numbers: there, a query is
/// words picked out of a caption; here, the first letters are nearly always
/// the first letters, and the interesting question is which of the forty names
/// that begin the same way is meant.
///
/// Case is a hint until it is typed: all lower case matches anything, and a
/// capital anywhere in what was typed means it was meant, so `str` finds
/// `String` and `String` does not find `stringify`. Typing lower case is what
/// everybody does when they mean to be quick, and typing a capital is nobody's
/// accident.
pub fn score(prefix: &str, name: &str) -> Option<i32> {
    if prefix.is_empty() {
        return Some(0);
    }
    let cased = prefix.chars().any(char::is_uppercase);
    let mut score = 0;
    let mut chars = name.char_indices().peekable();
    let mut previous: Option<usize> = None;
    let mut first = true;
    for wanted in prefix.chars() {
        let lower = wanted.to_lowercase().next().unwrap_or(wanted);
        loop {
            let (at, ch) = chars.next()?;
            let same = match cased {
                true => ch == wanted,
                false => ch.to_lowercase().next().unwrap_or(ch) == lower,
            };
            if !same {
                continue;
            }
            if ch == wanted {
                score += 2;
            }
            // Running along the name rather than picking letters out of it.
            if previous == Some(at) {
                score += 8;
            }
            // Or at the start of a word, which is what `snake_case`,
            // `kebab-case`, `Path::separated` and `camelCase` each mean by it.
            let before = name[..at].chars().next_back();
            let boundary = match before {
                None => true,
                Some(p) => {
                    !p.is_alphanumeric() || (p.is_lowercase() && ch.is_uppercase())
                }
            };
            if boundary {
                score += 6;
            }
            if first && at == 0 {
                // The name simply begins with what was typed. Worth saying
                // loudly: it is the difference between `len` finding `len`
                // and `len` finding `clone_from_slice`.
                score += 16;
            }
            first = false;
            score += 1;
            previous = Some(at + ch.len_utf8());
            break;
        }
    }
    // Typed whole, it is the one meant, whatever the server's order says.
    if chars.peek().is_none() && name.chars().count() == prefix.chars().count() {
        score += 32;
    }
    // Between two names matched the same way, the shorter one is the closer
    // fit — and a leading underscore is a name asking not to be picked.
    Some(score - name.chars().count() as i32 / 8 - i32::from(name.starts_with('_')) * 4)
}

/// A snippet as it arrives, flattened to text this editor can type, plus the
/// runs inside it to leave selected.
///
/// There are no tab stops here: they are a mode — the keyboard means something
/// else until you leave it — and this editor has no modes. What a snippet is
/// still worth is its *shape*, so `map(${1:f})` goes in as `map(f)` with `f`
/// selected, and the next thing typed replaces it. The stops after the first
/// are flattened to their defaults and left as ordinary text, which is what
/// they would have become anyway. One with nothing in it is a place to type,
/// and one written in several places is a caret at each, typed as one.
///
/// `$0`, where the server says the caret finally belongs, wins when there is
/// no other stop — that is a snippet whose shape is "put me here", like a pair
/// of brackets to type between.
pub fn flatten(text: &str) -> (String, Vec<(usize, usize)>) {
    // A stop may be named before the place that says what is in it.
    let mut defaults = HashMap::new();
    spell(text, &mut defaults);
    spell(text, &mut defaults)
}

/// The text of a snippet, each stop holding what `defaults` has under its
/// number, which every one that says so itself is added to.
fn spell(text: &str, defaults: &mut HashMap<u32, String>) -> (String, Vec<(usize, usize)>) {
    let mut out = String::new();
    // Characters, not bytes: what comes back from here is a span for a caret.
    let mut count = 0usize;
    let mut stops: Vec<(u32, usize, usize)> = Vec::new();
    let mut zero: Option<(usize, usize)> = None;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        // An escaped dollar, backslash or brace is the character itself.
        if ch == '\\' {
            if let Some(next) = chars.peek().copied().filter(|c| "$\\{}".contains(*c)) {
                chars.next();
                out.push(next);
                count += 1;
                continue;
            }
            out.push(ch);
            count += 1;
            continue;
        }
        if ch != '$' {
            out.push(ch);
            count += 1;
            continue;
        }
        // `$1`, a bare stop with nothing in it.
        if chars.peek().is_some_and(|c| c.is_ascii_digit()) {
            let mut number = 0u32;
            while let Some(digit) = chars.peek().and_then(|c| c.to_digit(10)) {
                number = number.saturating_mul(10).saturating_add(digit);
                chars.next();
            }
            let start = count;
            if let Some(said) = defaults.get(&number) {
                out.push_str(said);
                count += said.chars().count();
            }
            match number {
                0 => _ = zero.get_or_insert((start, count)),
                _ => stops.push((number, start, count)),
            }
            continue;
        }
        // `${1}`, `${1:default}` and `${1|one,two|}`, the last of which offers
        // a choice and is written out as the first of them. A name in place of
        // the number is a variable nothing here knows the worth of: what it is
        // by default, or nothing.
        if chars.next_if_eq(&'{').is_none() {
            out.push(ch);
            count += 1;
            continue;
        }
        let name: String = std::iter::from_fn(|| chars.next_if(|c| c.is_alphanumeric() || *c == '_')).collect();
        // One that only repeats another, changed, is nowhere to type.
        let repeats = chars.peek() == Some(&'/');
        let body = match chars.next() {
            // Nested stops inside a default are flattened by the same rules.
            Some(':') => spell(&up_to_brace(&mut chars), defaults).0,
            Some('|') => {
                let (mut choice, mut chosen) = (String::new(), false);
                while let Some(c) = chars.next() {
                    match c {
                        '|' => {
                            // The `}` that closes it.
                            chars.next();
                            break;
                        }
                        ',' => chosen = true,
                        _ => {
                            let written = if c == '\\' { chars.next() } else { Some(c) };
                            choice.extend(written.filter(|_| !chosen));
                        }
                    }
                }
                choice
            }
            // What it is made into on the way in, which nobody typed yet.
            Some(c) if c != '}' => {
                up_to_brace(&mut chars);
                String::new()
            }
            _ => String::new(),
        };
        let number = name.parse::<u32>().ok().filter(|_| !repeats);
        let body = match number {
            Some(number) if body.is_empty() => defaults.get(&number).cloned().unwrap_or_default(),
            Some(number) if number > 0 => defaults.entry(number).or_insert(body).clone(),
            _ => body,
        };
        let start = count;
        count += body.chars().count();
        out.push_str(&body);
        match number {
            Some(0) => _ = zero.get_or_insert((start, count)),
            Some(number) => stops.push((number, start, count)),
            None => {}
        }
    }
    let first = stops.iter().map(|(number, ..)| *number).min();
    let select = match first {
        Some(first) => stops.iter().filter(|(number, ..)| *number == first).map(|(_, start, end)| (*start, *end)).collect(),
        None => zero.into_iter().collect(),
    };
    (out, select)
}

/// What is left of a pair of braces, past the one that closes it. What is
/// escaped neither opens nor closes, and is still escaped.
fn up_to_brace(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut body = String::new();
    let mut depth = 0usize;
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                body.push(c);
                body.extend(chars.next());
                continue;
            }
            '{' => depth += 1,
            '}' if depth == 0 => break,
            '}' => depth -= 1,
            _ => {}
        }
        body.push(c);
    }
    body
}

/// A completion's text as it goes in at one place: the lines after its first
/// under the line it starts on, indented with what the file is, and ended the
/// way its lines are. `select` moves with it.
pub fn settle(
    text: &str,
    select: &[(usize, usize)],
    margin: &str,
    unit: &str,
    ending: &str,
) -> (String, Vec<(usize, usize)>) {
    let mut out = String::with_capacity(text.len());
    let mut count = 0;
    // Where each character of `text` came to be, its end included.
    let mut places = Vec::with_capacity(text.len() + 1);
    let mut leading = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        places.push(count);
        let mut put = |piece: &str| {
            out.push_str(piece);
            count += piece.chars().count();
        };
        match c {
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' => {
                put(ending);
                put(margin);
                leading = true;
            }
            '\t' if leading => put(unit),
            _ => {
                leading &= c == ' ';
                put(c.encode_utf8(&mut [0; 4]));
            }
        }
    }
    places.push(count);
    let place = |at: usize| places[at.min(places.len() - 1)];
    (out, select.iter().map(|(from, to)| (place(*from), place(*to))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block goes in under the line it is typed on, and what was to be
    /// selected in it still is.
    #[test]
    fn a_block_is_indented_like_the_file() {
        let (text, select) = flatten("if ${1:x} {\n\t$0\n}");
        assert_eq!(settle(&text, &select, "  ", "    ", "\n"), ("if x {\n      \n  }".into(), vec![(3, 4)]));
        let (text, select) = flatten("{\n\t$0\n}");
        let (text, select) = settle(&text, &select, "\t", "\t", "\r\n");
        assert_eq!((text.as_str(), select), ("{\r\n\t\t\r\n\t}", vec![(5, 5)]));
        assert_eq!(flatten(r"${1:a\}b}c"), ("a}bc".to_string(), vec![(0, 3)]));
    }

    /// What somebody typing towards a name expects to find first.
    #[test]
    fn a_name_that_begins_with_what_was_typed_wins() {
        let of = |prefix: &str, name: &str| score(prefix, name).unwrap_or(i32::MIN);
        assert!(of("len", "len") > of("len", "clone_from_slice"));
        assert!(of("str", "String") > of("str", "as_bytes"));
        // Word starts are how a short prefix reaches a long name.
        assert!(of("cfs", "clone_from_slice") > of("cfs", "cfxsomething_else_entirely"));
        assert!(of("nc", "newCount") > of("nc", "unclear"));
        // Case typed exactly is a hint, and case typed loosely still finds it.
        assert!(of("String", "String") > of("string", "String"));
        assert!(score("string", "String").is_some());
        // But a name that does not contain the letters at all is not a match,
        // whatever the case.
        assert!(score("String", "stringify").is_none());
        assert!(score("zzz", "String").is_none());
        // Nothing typed matches everything, and is the row order untouched.
        assert_eq!(score("", "anything"), Some(0));
        // A name asking not to be picked is not picked over one that is not.
        assert!(of("new", "new") > of("new", "_new"));
    }

    /// The name typed whole is worth more than one that only begins with it.
    #[test]
    fn the_whole_name_comes_before_a_longer_one() {
        assert!(score("for", "for") > score("for", "form"));
        assert!(score("For", "For") > score("For", "Form"));
        assert!(score("for", "FOR") > score("for", "form"));
    }

    /// A snippet is flattened to its shape, with the first stop selected.
    #[test]
    fn snippets_become_text_and_a_selection() {
        assert_eq!(flatten("map(${1:f})"), ("map(f)".into(), vec![(4, 5)]));
        // The lowest-numbered stop, not the first written.
        assert_eq!(
            flatten("${2:b} ${1:a}"),
            ("b a".into(), vec![(2, 3)]),
        );
        // A choice is written out as the first of them.
        assert_eq!(flatten("${1|pub,pub(crate)|} fn"), ("pub fn".into(), vec![(0, 3)]));
        // With nothing to select, `$0` says where the caret goes.
        assert_eq!(flatten("println!($0)"), ("println!()".into(), vec![(9, 9)]));
        assert_eq!(flatten("fn ${0:name}()"), ("fn name()".into(), vec![(3, 7)]));
        // A bare stop is a place to type, before the one to end at, and an
        // escaped dollar is a dollar.
        assert_eq!(flatten("log($1, $2)$0"), ("log(, )".into(), vec![(4, 4)]));
        assert_eq!(flatten("\\$$1x"), ("$x".into(), vec![(1, 1)]));
        assert_eq!(flatten("$1 = ${1:a}"), ("a = a".into(), vec![(0, 1), (4, 5)]), "one name, in both its places");
        assert_eq!(
            flatten("for (let ${1:i} = 0; $1 < ${2:n}; ${1}++)"),
            ("for (let i = 0; i < n; i++)".into(), vec![(9, 10), (16, 17), (23, 24)]),
        );
        // A variable nobody here can answer is dropped, not typed out.
        assert_eq!(flatten("// ${TM_FILENAME}"), ("// ".into(), vec![]));
        assert_eq!(flatten("${TM_SELECTED_TEXT:it} = ${1:x}"), ("it = x".into(), vec![(5, 6)]), "but for what it says to say instead");
        // A comma that is part of a choice, and one changed as it goes in.
        assert_eq!(flatten(r"${1|a\,b,c|}!"), ("a,b!".into(), vec![(0, 3)]));
        assert_eq!(flatten("${1/(.*)/${1:/upcase}/}!"), ("!".into(), vec![]));
        // Text with nothing in it is text.
        assert_eq!(flatten("plain"), ("plain".into(), vec![]));
    }
}
