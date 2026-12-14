//! The example in a doc comment, coloured as the code it is.
//!
//! JSDoc, rustdoc, Javadoc and docstrings are written in Markdown, and a
//! language's own definition scopes them as one long comment — so the example
//! in a fence is the comment's grey. This takes the text of every line inside
//! a `comment.*.documentation` scope, strips the comment's own marker off the
//! front of it (` * `, `///`, the indentation a docstring opened at), and hands
//! what is left to the Markdown definition, line by line, with a parse state of
//! its own. Markdown is what knows where a fence opens and closes, and its
//! fences embed whatever language they name.
//!
//! Only that embedded code is kept ([`Reader::code_stack`]). The prose, the
//! fence lines and the `code` in backticks stay the comment: a scheme has
//! rules for Markdown's own scopes, and a comment painted in them is a comment
//! that no longer looks like one.
//!
//! The highlight worker owns the walk; this owns the questions about one line:
//! where its doc text is, what Markdown makes of it, and how that lands on the
//! spans the host already gave the line.

use syntect::parsing::{
    ParseLineOutput, ParseState, Scope, ScopeStack, ScopeStackOp, SyntaxReference, SyntaxSet,
};

use super::Span;

/// The scopes the questions are asked with, made once per pass.
struct Marks {
    block: Scope,
    line: Scope,
    punctuation: Scope,
    /// What a fence's embedded language starts with.
    source: Scope,
}

impl Marks {
    fn new() -> Option<Marks> {
        Some(Marks {
            block: Scope::new("comment.block.documentation").ok()?,
            line: Scope::new("comment.line.documentation").ok()?,
            punctuation: Scope::new("punctuation.definition.comment").ok()?,
            source: Scope::new("source").ok()?,
        })
    }

    fn is_doc(&self, scope: Scope) -> bool {
        self.block.is_prefix_of(scope) || self.line.is_prefix_of(scope)
    }

    /// Whether the line can hold doc text at all, asked before replaying it:
    /// nearly every line answers no here and costs nothing more.
    fn touches(&self, before: &ScopeStack, ops: &[(usize, ScopeStackOp)]) -> bool {
        before.as_slice().iter().any(|s| self.is_doc(*s))
            || ops.iter().any(|(_, op)| matches!(op, ScopeStackOp::Push(s) if self.is_doc(*s)))
    }
}

/// Where one line's doc text is, in bytes of the line.
#[derive(Debug, PartialEq, Eq)]
struct DocText {
    /// The first byte inside the comment, marker included.
    first: usize,
    /// The text after the marker, end exclusive.
    start: usize,
    end: usize,
    /// Whether a marker (`*`, `///`, `/**`) came before the text.
    marked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No doc scope met yet.
    Before,
    /// Inside the comment, still on its marker and the blanks around it.
    Lead,
    Body,
    Done,
}

/// Where the doc text of `line` is: past the marker, up to the end of the
/// comment or the line. `None` when no character of the line is in a doc
/// comment.
fn doc_text(marks: &Marks, before: &ScopeStack, line: &str, ops: &[(usize, ScopeStackOp)]) -> Option<DocText> {
    if !marks.touches(before, ops) {
        return None;
    }
    let visible = line.trim_end_matches(['\n', '\r']).len();
    let mut stack = before.clone();
    let mut phase = Phase::Before;
    let mut text = DocText { first: 0, start: 0, end: 0, marked: false };
    let mut lead_end = 0;
    let mut visit = |from: usize, to: usize, stack: &[Scope]| {
        let doc = stack.iter().any(|s| marks.is_doc(*s));
        let marker = stack.last().is_some_and(|s| marks.punctuation.is_prefix_of(*s));
        let blank = line[from..to].trim().is_empty();
        if phase == Phase::Before && doc {
            phase = Phase::Lead;
            text.first = from;
            lead_end = from;
        }
        match phase {
            Phase::Before | Phase::Done => {}
            Phase::Lead | Phase::Body if !doc => phase = Phase::Done,
            Phase::Lead if marker => {
                text.marked = true;
                lead_end = to;
            }
            Phase::Lead if blank => {}
            Phase::Lead => {
                text.start = if text.marked { lead_end } else { text.first };
                text.end = to;
                phase = Phase::Body;
            }
            // A marker after the text is the comment closing.
            Phase::Body if marker => phase = Phase::Done,
            Phase::Body => text.end = to,
        }
    };
    let mut from = 0;
    for (offset, op) in ops {
        let offset = (*offset).min(visible);
        if offset > from {
            visit(from, offset, stack.as_slice());
            from = offset;
        }
        stack.apply(op).ok()?;
    }
    if visible > from {
        visit(from, visible, stack.as_slice());
    }
    match phase {
        Phase::Before => None,
        // A comment with nothing but its marker on this line: an empty line of
        // Markdown, which ends a paragraph like any other.
        Phase::Lead => {
            let at = if text.marked { lead_end } else { text.first };
            Some(DocText { start: at, end: at, ..text })
        }
        Phase::Body | Phase::Done => {
            if text.end < text.start {
                text.end = text.start;
            }
            Some(text)
        }
    }
}

/// A fence line: its character, how many of them, and what follows.
fn fence(text: &str) -> Option<(u8, usize, &str)> {
    let text = text.trim_start_matches([' ', '\t']);
    let mark = *text.as_bytes().first().filter(|c| matches!(c, b'`' | b'~'))?;
    let len = text.bytes().take_while(|c| *c == mark).count();
    (len >= 3).then(|| (mark, len, &text[len..]))
}

/// The Markdown reading of one doc comment, as it stands before a line: what
/// a checkpoint has to carry so a walk resumed inside a comment reads it the
/// way one from the top would.
#[derive(Clone)]
pub struct Injection {
    state: ParseState,
    pub stack: ScopeStack,
    /// The fence open, by its character and length. Tracked here rather than
    /// asked of Markdown, because a bare fence opens a block in the file's own
    /// language and closes one, and only which it is says whether to name it.
    fence: Option<(u8, usize)>,
    /// The column the comment opened at, which is how much indentation a line
    /// with no marker of its own loses: a docstring's body is indented with
    /// the code, and four spaces of that would be a code block to Markdown.
    indent: usize,
    /// How many lines the parser has read, which is how its corrections name
    /// them (`ParseLineOutput::replayed`).
    pub count: usize,
}

impl Injection {
    pub fn is_speculative(&self) -> bool {
        self.state.is_speculative()
    }

    /// Whether two readings are the same from here on.
    pub fn same(this: &Option<Injection>, other: &Option<Injection>) -> bool {
        match (this, other) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.fence == b.fence
                    && a.indent == b.indent
                    && a.stack == b.stack
                    && a.state.is_equivalent_to(&b.state)
            }
            _ => false,
        }
    }
}

/// What Markdown made of one line's doc text.
pub struct Read {
    /// The character column of the line the text starts at.
    pub column: usize,
    /// The byte of the line the text starts at.
    pub byte: usize,
    /// How many characters of `fed` are the line's; past them is the language
    /// a bare fence was named with, which nobody can see.
    pub chars: usize,
    /// What the parser was given.
    pub fed: String,
    pub output: ParseLineOutput,
    /// The parser's count for this line. See [`Injection::count`].
    pub count: usize,
}

/// Reads doc comments for one host syntax.
pub struct Reader<'s> {
    marks: Marks,
    set: &'s SyntaxSet,
    markdown: &'s SyntaxReference,
    /// What a bare fence is named, so it is read as the file's own language —
    /// which is what rustdoc and JSDoc's `@example` take it to be.
    tag: Option<&'s str>,
}

impl<'s> Reader<'s> {
    pub fn new(set: &'s SyntaxSet, markdown: &'s SyntaxReference, host: &'s SyntaxReference) -> Option<Reader<'s>> {
        Some(Reader {
            marks: Marks::new()?,
            set,
            markdown,
            tag: host.file_extensions.first().map(String::as_str),
        })
    }

    /// The stack a character of doc text is drawn with, when it is code in a
    /// fence: what the host has outside the comment, then the embedded
    /// language's own scopes. `None` for everything else, which stays the
    /// comment — so code is drawn as code, not as code in a comment.
    pub fn code_stack(&self, host: &[Scope], inner: &[Scope]) -> Option<Vec<Scope>> {
        let code = inner.iter().position(|s| self.marks.source.is_prefix_of(*s))?;
        let outside = host.iter().position(|s| self.marks.is_doc(*s)).unwrap_or(host.len());
        Some(host[..outside].iter().chain(&inner[code..]).copied().collect())
    }

    /// Read the doc text of `line`, whose host ops are `ops` from `before`.
    ///
    /// A line with none ends the comment, and `inner` goes with it. The ops
    /// that come back are not applied to `inner.stack`: the caller does that,
    /// as it does the host's, because it is also where they become spans.
    pub fn line(
        &self,
        inner: &mut Option<Injection>,
        before: &ScopeStack,
        line: &str,
        ops: &[(usize, ScopeStackOp)],
    ) -> Option<Read> {
        let Some(text) = doc_text(&self.marks, before, line, ops) else {
            *inner = None;
            return None;
        };
        let reading = inner.get_or_insert_with(|| Injection {
            state: ParseState::new(self.markdown),
            stack: ScopeStack::new(),
            fence: None,
            indent: line[..text.first].chars().count(),
            count: 0,
        });
        let body = &line[text.start..text.end];
        let skip = match text.marked {
            true => body.strip_prefix(' ').map_or(0, |_| 1),
            false => body.bytes().take(reading.indent).take_while(|c| matches!(c, b' ' | b'\t')).count(),
        };
        let start = text.start + skip;
        let body = &line[start..text.end];
        let mut fed = String::with_capacity(body.len() + 8);
        fed.push_str(body);
        if let Some((mark, len, info)) = fence(body) {
            match reading.fence {
                Some((open, at_least)) => {
                    if mark == open && len >= at_least && info.trim().is_empty() {
                        reading.fence = None;
                    }
                }
                None => {
                    reading.fence = Some((mark, len));
                    if info.trim().is_empty()
                        && let Some(tag) = self.tag
                    {
                        fed.push_str(tag);
                    }
                }
            }
        }
        fed.push('\n');
        let Ok(output) = reading.state.parse_line(&fed, self.set) else {
            // A definition that cannot make progress: the comment goes back to
            // being a comment rather than coloured from a state nobody trusts.
            *inner = None;
            return None;
        };
        reading.count += 1;
        Some(Read {
            column: line[..start].chars().count(),
            byte: start,
            chars: body.chars().count(),
            fed,
            output,
            count: reading.count,
        })
    }
}

/// Spans of the text Markdown was given, moved to where that text is on the
/// line and cut at what the line holds.
pub fn placed(spans: &[Span], read: &Read) -> Box<[Span]> {
    let (column, chars) = (read.column as u32, read.chars as u32);
    spans
        .iter()
        .filter(|s| s.start < chars)
        .map(|s| Span {
            start: s.start + column,
            end: s.end.min(chars) + column,
            scope: s.scope,
        })
        .collect()
}

/// The host's spans with the doc text's laid over them: where both cover a
/// character, `combine` names the stack that is the two of them together.
pub fn overlay(host: &[Span], inner: &[Span], mut combine: impl FnMut(u32, u32) -> u32) -> Box<[Span]> {
    let mut out: Vec<Span> = Vec::with_capacity(host.len() + inner.len());
    let mut push = |start: u32, end: u32, scope: u32| match out.last_mut() {
        Some(last) if last.end == start && last.scope == scope => last.end = end,
        _ => out.push(Span { start, end, scope }),
    };
    let mut next = 0;
    for span in host {
        let mut at = span.start;
        while at < span.end {
            while inner.get(next).is_some_and(|i| i.end <= at) {
                next += 1;
            }
            match inner.get(next) {
                Some(i) if i.start <= at => {
                    let to = i.end.min(span.end);
                    push(at, to, combine(span.scope, i.scope));
                    at = to;
                }
                Some(i) if i.start < span.end => {
                    push(at, i.start, span.scope);
                    at = i.start;
                }
                _ => {
                    push(at, span.end, span.scope);
                    at = span.end;
                }
            }
        }
    }
    out.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(start: u32, end: u32, scope: u32) -> Span {
        Span { start, end, scope }
    }

    fn triples(spans: &[Span]) -> Vec<(u32, u32, u32)> {
        spans.iter().map(|s| (s.start, s.end, s.scope)).collect()
    }

    #[test]
    fn an_overlay_splits_the_host_where_the_doc_text_starts_and_stops() {
        let host = [span(0, 3, 0), span(3, 10, 1)];
        let inner = [span(4, 6, 0), span(6, 8, 1)];
        let out = overlay(&host, &inner, |h, i| 10 + h * 2 + i);
        assert_eq!(triples(&out), vec![(0, 3, 0), (3, 4, 1), (4, 6, 12), (6, 8, 13), (8, 10, 1)]);
    }

    #[test]
    fn an_overlay_across_two_host_spans_takes_each_its_own_stack() {
        let host = [span(0, 4, 0), span(4, 8, 1)];
        let inner = [span(2, 6, 5)];
        let out = overlay(&host, &inner, |h, i| 10 * h + i);
        assert_eq!(triples(&out), vec![(0, 2, 0), (2, 4, 5), (4, 6, 15), (6, 8, 1)]);
    }

    #[test]
    fn placed_spans_lose_the_columns_the_line_does_not_have() {
        let read = Read {
            column: 3,
            byte: 3,
            chars: 3,
            fed: "```js\n".into(),
            output: ParseLineOutput::default(),
            count: 1,
        };
        let out = placed(&[span(0, 3, 0), span(3, 5, 1)], &read);
        assert_eq!(triples(&out), vec![(3, 6, 0)]);
    }

    #[test]
    fn a_fence_is_three_of_one_character() {
        assert_eq!(fence("```js"), Some((b'`', 3, "js")));
        assert_eq!(fence("  ~~~~"), Some((b'~', 4, "")));
        assert_eq!(fence("``"), None);
        assert_eq!(fence("text ```"), None);
    }

    /// The ops a definition would give ` * text` inside a JSDoc comment.
    fn jsdoc_line() -> (ScopeStack, Vec<(usize, ScopeStackOp)>) {
        let mut before = ScopeStack::new();
        before.push(Scope::new("source.js").unwrap());
        before.push(Scope::new("comment.block.documentation.js").unwrap());
        let punct = Scope::new("punctuation.definition.comment.js").unwrap();
        (before, vec![(1, ScopeStackOp::Push(punct)), (2, ScopeStackOp::Pop(1))])
    }

    #[test]
    fn the_marker_is_not_doc_text() {
        let marks = Marks::new().unwrap();
        let (before, ops) = jsdoc_line();
        let text = doc_text(&marks, &before, " * text\n", &ops).unwrap();
        assert_eq!(text, DocText { first: 0, start: 2, end: 7, marked: true });
    }

    #[test]
    fn a_line_outside_any_doc_comment_has_no_doc_text() {
        let marks = Marks::new().unwrap();
        let mut before = ScopeStack::new();
        before.push(Scope::new("source.js").unwrap());
        assert_eq!(doc_text(&marks, &before, "let x = 1\n", &[]), None);
    }

    #[test]
    fn a_line_of_nothing_but_the_marker_is_an_empty_line() {
        let marks = Marks::new().unwrap();
        let (before, ops) = jsdoc_line();
        let text = doc_text(&marks, &before, " *\n", &ops).unwrap();
        assert_eq!((text.start, text.end), (2, 2));
    }
}

