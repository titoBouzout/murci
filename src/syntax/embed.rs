//! Code inside other code, coloured as the language it is written in.
//!
//! A host file says so in three ways, and each is a *region* of a line:
//!
//! - **A fenced example in a doc comment.** JSDoc, rustdoc, Javadoc and
//!   docstrings are Markdown, which a definition scopes as one long comment.
//!   The text after the comment's marker (` * `, `///`, a docstring's
//!   indentation) goes to the Markdown definition, whose fences embed the
//!   language they name; only that embedded code is kept ([`Reader::code_stack`]).
//! - **A tagged template** — `` gql`…` ``, `` styled.div`…` `` — whose tag
//!   `template_tags` maps to a language. Sublime's JavaScript already embeds
//!   `css`, `html`, `js`, `json` and `sql` itself; a template it embedded is
//!   left to it.
//! - **A `language=sql` comment** before a string, the convention JetBrains
//!   reads: on the line above it, or before it on the same line.
//! - **A JSDoc type**, the `{…}` after a block tag, read as a TypeScript type
//!   behind a `type _ = ` nobody sees; Sublime leaves it comment text. One
//!   that goes on over lines is read with the lines of it above in the prime.
//!
//! A region the host's definition already says something about is the
//! definition's: a string it embeds a language in, a character of a doc
//! comment it scopes beyond being comment. `embed_over_definition` reads it anyway.
//!
//! Each region is handed, line by line, to a parser of its own (an
//! [`Injection`]) that the highlight worker carries in its checkpoints, so a
//! walk resumed inside one reads it the way one from the top would. A string's
//! `${…}` is fed as spaces and keeps the host's colours.
//!
//! The highlight worker owns the walk; this owns the questions about one line:
//! where its regions are, what their languages make of them, and how that
//! lands on the spans the host already gave the line.

use std::sync::Arc;

use syntect::parsing::{
    ParseLineOutput, ParseState, Scope, ScopeStack, ScopeStackOp, SyntaxReference, SyntaxSet,
};

use super::Span;
use super::sublime::Syntaxes;

/// What is read as embedded code: the editor's answers, as a request carries them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Embeds {
    /// `doc_examples` in `editor.json`.
    pub doc_examples: bool,
    /// `jsdoc_types` in `editor.json`.
    pub jsdoc_types: bool,
    /// `language_comments` in `editor.json`.
    pub language_comments: bool,
    /// `template_tags` in `editor.json`: `tag=Syntax`, one per entry.
    pub template_tags: Arc<[String]>,
    /// `embed_over_definition` in `editor.json`: read a region even where the
    /// host's definition already scopes it.
    pub over_definition: bool,
}

/// The scopes the questions are asked with, made once per pass.
struct Marks {
    block: Scope,
    line: Scope,
    punctuation: Scope,
    /// What a fence's embedded language starts with.
    source: Scope,
    text: Scope,
    comment: Scope,
    string: Scope,
    meta_string: Scope,
    interpolation: Scope,
    string_punctuation: Scope,
    /// A string's prefix, as `r` and `f` are to Python.
    string_storage: Scope,
}

impl Marks {
    fn new() -> Option<Marks> {
        Some(Marks {
            block: Scope::new("comment.block.documentation").ok()?,
            line: Scope::new("comment.line.documentation").ok()?,
            punctuation: Scope::new("punctuation.definition.comment").ok()?,
            source: Scope::new("source").ok()?,
            text: Scope::new("text").ok()?,
            comment: Scope::new("comment").ok()?,
            string: Scope::new("string").ok()?,
            meta_string: Scope::new("meta.string").ok()?,
            interpolation: Scope::new("meta.interpolation").ok()?,
            string_punctuation: Scope::new("punctuation.definition.string").ok()?,
            string_storage: Scope::new("storage.type.string").ok()?,
        })
    }

    fn is_doc(&self, scope: Scope) -> bool {
        self.block.is_prefix_of(scope) || self.line.is_prefix_of(scope)
    }

    fn is_string(&self, scope: Scope) -> bool {
        self.string.is_prefix_of(scope) || self.meta_string.is_prefix_of(scope)
    }

    /// Whether the line can hold doc text at all, asked before replaying it:
    /// nearly every line answers no here and costs nothing more.
    fn touches(&self, before: &ScopeStack, ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone) -> bool {
        before.as_slice().iter().any(|s| self.is_doc(*s))
            || ops.into_iter().any(|(_, op)| matches!(op, ScopeStackOp::Push(s) if self.is_doc(s)))
    }

    /// What a run under `stack` is to a string, and the depth of the outermost
    /// string scope when it is in one.
    fn part(&self, stack: &[Scope]) -> (Part, usize) {
        let depth = stack.iter().position(|s| self.is_string(*s));
        if let Some(depth) = depth
            && !stack[..depth].iter().any(|s| self.comment.is_prefix_of(*s))
        {
            let after = &stack[depth + 1..];
            let part = if after.iter().any(|s| self.interpolation.is_prefix_of(*s)) {
                Part::Gap
            } else if after.iter().any(|s| self.source.is_prefix_of(*s) || self.text.is_prefix_of(*s)) {
                Part::Embedded
            } else if after.iter().any(|s| self.string_punctuation.is_prefix_of(*s) || self.string_storage.is_prefix_of(*s)) {
                Part::Delim
            } else {
                Part::Content
            };
            return (part, depth);
        }
        match stack.iter().any(|s| self.comment.is_prefix_of(*s)) {
            true => (Part::Comment, 0),
            false => (Part::Outside, 0),
        }
    }
}

/// Visit each run of `line` up to its line break, with the stack over it.
fn runs(
    before: &ScopeStack,
    line: &str,
    ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone,
    mut visit: impl FnMut(usize, usize, &[Scope]),
) -> Option<()> {
    let visible = line.trim_end_matches(['\n', '\r']).len();
    let mut stack = before.clone();
    let mut from = 0;
    for (offset, op) in ops {
        let offset = offset.min(visible);
        if offset > from {
            visit(from, offset, stack.as_slice());
            from = offset;
        }
        stack.apply(&op).ok()?;
    }
    if visible > from {
        visit(from, visible, stack.as_slice());
    }
    Some(())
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
fn doc_text(marks: &Marks, before: &ScopeStack, line: &str, ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone) -> Option<DocText> {
    if !marks.touches(before, ops.clone()) {
        return None;
    }
    let mut phase = Phase::Before;
    let mut text = DocText { first: 0, start: 0, end: 0, marked: false };
    let mut lead_end = 0;
    runs(before, line, ops, |from, to, stack| {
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
    })?;
    match phase {
        // An empty line inside a comment has no run to be in it, and is still
        // the comment's: a docstring's blank line, which must not end Markdown's reading.
        Phase::Before if line.trim_end_matches(['\n', '\r']).is_empty() && before.as_slice().iter().any(|s| marks.is_doc(*s)) => {
            Some(DocText { first: 0, start: 0, end: 0, marked: false })
        }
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
    // Backticks further along are code between backticks, on this one line.
    let inline = mark == b'`' && text[len..].contains('`');
    (len >= 3 && !inline).then(|| (mark, len, &text[len..]))
}

/// How many lines from a place its fences are looked for: what is asked on the
/// UI thread never reads a whole file.
const BLOCK_LINES: usize = 1000;

/// Code of one language in a file of another: between two fences of a Markdown
/// file, or the tags of a script in a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub language: super::Language,
    /// The lines between the fences.
    pub lines: std::ops::Range<usize>,
    /// The other scripts of the page, which share their names with this one.
    pub beside: Vec<std::ops::Range<usize>>,
}

/// Whether files of a language have blocks of others in them.
pub fn is_host(language: super::Language) -> bool {
    matches!(language, super::Language::Markdown | super::Language::Html)
}

/// The block a line of a file is in, where there is one.
pub fn block_in(host: super::Language, text: &ropey::Rope, line: usize) -> Option<Block> {
    match host {
        super::Language::Markdown => block_at(text, line),
        super::Language::Html => script_at(text, line),
        _ => None,
    }
}

/// The script a line of a page is in: whole lines of it, from the one after its
/// tag to the one before its end.
fn script_at(text: &ropey::Rope, line: usize) -> Option<Block> {
    let (first, last) = (line.saturating_sub(BLOCK_LINES), (line + BLOCK_LINES).min(text.len_lines()));
    let mut scripts = Vec::new();
    let mut open = None;
    for (n, written) in (first..last).zip(text.lines_at(first)) {
        let written = std::borrow::Cow::<str>::from(written);
        if !written.contains('<') {
            continue;
        }
        let written = written.to_ascii_lowercase();
        let mut rest = written.as_str();
        if let Some(at) = rest.find("</script") {
            scripts.extend(open.take().map(|(start, language)| (language, start..n)));
            rest = &rest[at + 1..];
        }
        if open.is_none() {
            open = script_tag(rest).map(|language| (n + 1, language));
        }
    }
    // Being typed, with no end yet.
    if last == text.len_lines() {
        scripts.extend(open.map(|(start, language)| (language, start..last)));
    }
    let own = scripts.iter().position(|(_, lines)| lines.contains(&line))?;
    let (language, lines) = scripts.remove(own);
    let language = language?;
    let beside = scripts.into_iter().filter(|(other, _)| language.is_script() && *other == Some(language)).map(|(_, lines)| lines).collect();
    Some(Block { language, lines, beside })
}

/// What is in the script whose tag ends a line, where that is known: a page may
/// have templates in one, or data. The line is in small letters.
fn script_tag(line: &str) -> Option<Option<super::Language>> {
    let tag = line.get(line.rfind("<script")? + "<script".len()..)?.trim_end().strip_suffix('>')?;
    if tag.contains('>') || !(tag.is_empty() || tag.starts_with(char::is_whitespace)) {
        return None;
    }
    let value = |name: &str| {
        let said = tag.split_once(&format!(" {name}="))?.1;
        Some(said.trim_start_matches(['"', '\'']).split(['"', '\'', ' ']).next().unwrap_or_default())
    };
    Some(match (value("type").unwrap_or_default(), value("lang").unwrap_or_default()) {
        (_, "ts" | "typescript") => Some(super::Language::TypeScript),
        ("" | "module", _) => Some(super::Language::JavaScript),
        (kind, _) if kind.ends_with("javascript") || kind.ends_with("ecmascript") => Some(super::Language::JavaScript),
        (kind, _) if kind.ends_with("json") || kind == "importmap" => Some(super::Language::Json),
        _ => None,
    })
}

/// The block of code a line of Markdown is in, where its fence names a language.
fn block_at(text: &ropey::Rope, line: usize) -> Option<Block> {
    let fence_on = |n: usize| {
        let line = text.get_line(n)?;
        line.chars().find(|c| !matches!(c, ' ' | '\t')).filter(|c| matches!(c, '`' | '~'))?;
        fence(line.to_string().trim_end()).map(|(mark, len, info)| (mark, len, info.to_string()))
    };
    if fence_on(line).is_some() {
        return None;
    }
    // One that closes a block names nothing, and neither is this line in one then.
    let (open, (mark, len, info)) = (0..line).rev().take(BLOCK_LINES).find_map(|n| Some((n, fence_on(n)?)))?;
    let language = super::Language::from_id(super::markdown::fence_tag(&info))?;
    let last = text.len_lines();
    let closes = |n: &usize| fence_on(*n).is_some_and(|(with, long, rest)| with == mark && long >= len && rest.trim().is_empty());
    let end = match (line + 1..last).take(BLOCK_LINES).find(closes) {
        Some(end) => end,
        // Being typed, with no end yet.
        None if last - line <= BLOCK_LINES => last,
        None => return None,
    };
    Some(Block { language, lines: open + 1..end, beside: Vec::new() })
}

/// What a run of a line is, as far as strings go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Outside,
    Comment,
    /// A string's quote or prefix.
    Delim,
    /// An interpolation: the host's, fed as blanks.
    Gap,
    /// Code the host's definition already embeds in the string.
    Embedded,
    Content,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    /// Its opening quote, before any content.
    Opening,
    Body,
    Closed,
}

/// One string on a line.
struct Region {
    depth: usize,
    /// The byte the string opens at, when it opens on this line.
    opened: Option<usize>,
    /// Its content, end exclusive.
    start: usize,
    end: usize,
    /// Interpolations inside the content.
    gaps: Vec<(usize, usize)>,
    quote: Quote,
    embedded: bool,
}

/// The strings of one line, and the `language=` comments before them.
#[derive(Default)]
struct Scan<'l> {
    regions: Vec<Region>,
    markers: Vec<(usize, &'l str)>,
    /// Where the line's first code is: anything but strings, comments and blanks.
    code: Option<usize>,
}

/// The language a `language=` comment names, and where it starts.
fn marker(text: &str) -> Option<(usize, &str)> {
    let at = text.find("language")?;
    let rest = text[at + "language".len()..].trim_start().strip_prefix('=')?.trim_start();
    let len = rest
        .find(|c: char| !(c.is_alphanumeric() || "_+#.-".contains(c)))
        .unwrap_or(rest.len());
    (len > 0).then(|| (at, &rest[..len]))
}

/// The tag in front of a template's backtick: `gql`, `styled.div`, the
/// `styled` of `styled(Button)`, or the word of a `/* graphql */` comment.
fn tag_of(before: &str) -> Option<Tag<'_>> {
    let mut text = before.trim_end();
    if let Some(rest) = text.strip_suffix("*/") {
        let open = rest.rfind("/*")?;
        let word = rest[open + 2..].trim();
        return (!word.is_empty()).then_some(Tag::Comment(word));
    }
    if text.ends_with(')') {
        let mut depth = 0usize;
        let mut cut = None;
        for (at, c) in text.char_indices().rev() {
            match c {
                ')' => depth += 1,
                '(' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        cut = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        text = text[..cut?].trim_end();
    }
    let start = text
        .char_indices()
        .rev()
        .find(|(_, c)| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.')))
        .map_or(0, |(at, c)| at + c.len_utf8());
    let chain = text[start..].trim_matches('.');
    (!chain.is_empty()).then_some(Tag::Name(chain))
}

#[derive(Debug, PartialEq, Eq)]
enum Tag<'a> {
    /// `gql`, `styled.div`: only what `template_tags` names.
    Name(&'a str),
    /// `/* graphql */`: the table, or a language by that name.
    Comment(&'a str),
}

/// What an [`Injection`] is reading.
#[derive(Clone, PartialEq, Eq)]
enum Kind {
    /// A doc comment, as Markdown.
    Doc {
        /// The fence open, by its character and length. Tracked here rather
        /// than asked of Markdown, because a bare fence opens a block in the
        /// file's own language and closes one, and only which it is says
        /// whether to name it.
        fence: Option<(u8, usize)>,
        /// The column the comment opened at, which is how much indentation a
        /// line with no marker of its own loses: a docstring's body is
        /// indented with the code, and four spaces of that would be a code
        /// block to Markdown.
        indent: usize,
    },
    /// A string, by the depth of its scope; `done` once its closing quote is read.
    Str { depth: usize, done: bool },
}

/// One region's reading, as it stands before a line: what a checkpoint has
/// to carry so a walk resumed inside it reads it the way one from the top would.
#[derive(Clone)]
pub struct Injection {
    state: ParseState,
    pub stack: ScopeStack,
    kind: Kind,
    /// How many lines the parser has read, which is how its corrections name
    /// them (`ParseLineOutput::replayed`).
    pub count: usize,
}

/// How far back a `fail` may take the colourer. Sublime Text goes back without
/// end and syntect thousands of lines, but nothing is reused while a branch is
/// open: at that, a key typed in `jquery.js` costs tens of times as much.
const REWIND_LINES: usize = 128;

/// A parser to colour with, at the start of a text.
pub fn parser(syntax: &SyntaxReference) -> ParseState {
    let mut state = ParseState::new(syntax);
    state.rewind_lines(REWIND_LINES);
    state
}

impl Injection {
    fn new(syntax: &SyntaxReference, kind: Kind) -> Injection {
        Injection { state: parser(syntax), stack: ScopeStack::new(), kind, count: 0 }
    }

    pub fn is_speculative(&self) -> bool {
        self.state.is_speculative()
    }
}

/// What a line hands the next: the region still open across the line break,
/// and a `language=` comment still waiting for its string.
#[derive(Clone, Default)]
pub struct Carry {
    pub open: Option<Injection>,
    marker: Option<Box<str>>,
    /// A JSDoc type whose braces have not closed yet.
    jsdoc: Option<OpenType>,
}

/// A JSDoc type still open at the end of a line: its text so far, joined onto
/// one line, and how deep in braces it is.
#[derive(Clone, PartialEq, Eq)]
struct OpenType {
    text: String,
    depth: usize,
}

/// How long an open JSDoc type may grow, in bytes, before it is let go: each
/// line of it is read behind all of it above, and a `{` nobody closes is not a type.
const TYPE_REACH: usize = 2048;

impl Carry {
    pub fn is_speculative(&self) -> bool {
        self.open.as_ref().is_some_and(Injection::is_speculative)
    }

    /// Whether two carries read every line from here on the same way.
    pub fn same(&self, other: &Carry) -> bool {
        self.marker == other.marker
            && self.jsdoc == other.jsdoc
            && match (&self.open, &other.open) {
                (None, None) => true,
                (Some(a), Some(b)) => a.kind == b.kind && a.stack == b.stack && a.state.is_equivalent_to(&b.state),
                _ => false,
            }
    }
}

/// Whose parser read a region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// [`Carry::open`]'s, which came in open from the line above.
    Carried,
    /// A parser of its own that ends with the region, on this line.
    Closed,
    /// The parser in [`Line::opened`], which goes on to the next line and
    /// becomes [`Carry::open`] when this read is taken.
    Opened,
}

/// What a region's language made of one line of it.
#[derive(Clone)]
pub struct Read {
    /// The character column of the line the text starts at.
    pub column: usize,
    /// How many characters of `fed` are the line's; past them is the language
    /// a bare fence was named with, which nobody can see.
    pub chars: usize,
    /// How many characters at the front of `fed` are not the line's: what
    /// puts the parser in the right context, which nobody can see.
    pub skip: usize,
    /// What the parser was given.
    pub fed: String,
    pub output: ParseLineOutput,
    /// The parser's count for this line. See [`Injection::count`].
    pub count: usize,
    pub role: Role,
}

/// One line's reads, in the order they are on the line: a carried one first,
/// an opened one last.
#[derive(Default)]
pub struct Line {
    pub reads: Vec<Read>,
    pub opened: Option<Injection>,
}

/// A region found on a line, before it is read.
enum Found<'r> {
    Doc(DocText),
    Str(&'r Region, Option<&'r SyntaxReference>),
}

/// Reads the regions of one host syntax.
pub struct Reader<'s> {
    marks: Marks,
    syntaxes: &'s Syntaxes,
    set: &'s SyntaxSet,
    markdown: Option<&'s SyntaxReference>,
    /// What a bare fence is named, so it is read as the file's own language —
    /// which is what rustdoc and JSDoc's `@example` take it to be.
    tag: Option<&'s str>,
    tags: &'s [String],
    language_comments: bool,
    /// What a JSDoc type is read with, in a JavaScript or TypeScript host.
    types: Option<&'s SyntaxReference>,
    /// [`Embeds::over_definition`].
    over: bool,
}

impl<'s> Reader<'s> {
    /// `None` when nothing is read as embedded at all.
    pub fn new(syntaxes: &'s Syntaxes, set: &'s SyntaxSet, host: &'s SyntaxReference, embeds: &'s Embeds) -> Option<Reader<'s>> {
        let markdown = embeds
            .doc_examples
            .then(|| syntaxes.resolve(None, super::Language::Markdown, None, "").syntax);
        let family = host.scope.build_string();
        let types = (embeds.jsdoc_types
            && ["source.js", "source.ts", "source.jsx", "source.tsx"]
                .iter()
                .any(|root| family == *root || family.starts_with(&format!("{root}."))))
        .then(|| syntaxes.resolve(None, super::Language::TypeScript, None, "").syntax);
        if markdown.is_none() && types.is_none() && !embeds.language_comments && embeds.template_tags.is_empty() {
            return None;
        }
        Some(Reader {
            marks: Marks::new()?,
            syntaxes,
            set,
            markdown,
            tag: host.file_extensions.first().map(String::as_str),
            tags: &embeds.template_tags,
            language_comments: embeds.language_comments,
            types,
            over: embeds.over_definition,
        })
    }

    /// The stack a character of a region is drawn with, when it is code: what
    /// the host has outside the comment or string, then the embedded
    /// language's own scopes. `None` for everything else, which stays the
    /// host's — the prose of a doc comment, a string's `${…}`, and a character
    /// of a doc comment the host already scopes as more than comment.
    pub fn code_stack(&self, host: &[Scope], inner: &[Scope]) -> Option<Vec<Scope>> {
        if let Some(outside) = host.iter().position(|s| self.marks.is_doc(*s)) {
            if !self.over && host[outside + 1..].iter().any(|s| !self.marks.is_doc(*s)) {
                return None;
            }
            let code = inner.iter().position(|s| self.marks.source.is_prefix_of(*s))?;
            return Some(host[..outside].iter().chain(&inner[code..]).copied().collect());
        }
        let depth = host.iter().position(|s| self.marks.is_string(*s))?;
        if host[depth + 1..].iter().any(|s| self.marks.interpolation.is_prefix_of(*s)) {
            return None;
        }
        Some(host[..depth].iter().chain(inner).copied().collect())
    }

    /// The strings of a line, and the `language=` comments on it.
    fn scan<'l>(&self, before: &ScopeStack, line: &'l str, ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone) -> Option<Scan<'l>> {
        let mut scan = Scan::default();
        let mut current: Option<Region> = None;
        let (opens_inside, open_depth) = self.marks.part(before.as_slice());
        let continued = !matches!(opens_inside, Part::Outside | Part::Comment);
        // A comment's text, whole: a definition may scope `language`, `=` and the name apart.
        let mut comment: Option<(usize, usize)> = None;
        let flush = |comment: &mut Option<(usize, usize)>, markers: &mut Vec<(usize, &'l str)>| {
            if let Some((from, to)) = comment.take()
                && let Some((at, word)) = marker(&line[from..to])
            {
                markers.push((from + at, word));
            }
        };
        runs(before, line, ops, |from, to, stack| {
            let (part, depth) = match self.marks.part(stack) {
                (Part::Embedded, depth) if self.over => (Part::Content, depth),
                found => found,
            };
            let in_string = !matches!(part, Part::Outside | Part::Comment);
            if current.as_ref().is_some_and(|r| !in_string || r.depth != depth) {
                scan.regions.extend(current.take());
            }
            if part != Part::Comment && self.language_comments {
                flush(&mut comment, &mut scan.markers);
            }
            match part {
                Part::Outside if scan.code.is_none() && !line[from..to].trim().is_empty() => scan.code = Some(from),
                Part::Outside => {}
                Part::Comment => comment = Some((comment.map_or(from, |(start, _)| start), to)),
                _ => {
                    let region = current.get_or_insert_with(|| {
                        let carried = from == 0 && continued && open_depth == depth;
                        Region {
                            depth,
                            opened: (!carried).then_some(from),
                            start: from,
                            end: from,
                            gaps: Vec::new(),
                            quote: if carried { Quote::Body } else { Quote::Opening },
                            embedded: false,
                        }
                    });
                    match (part, region.quote) {
                        (Part::Embedded, _) => region.embedded = true,
                        (_, Quote::Closed) => {}
                        (Part::Delim, Quote::Opening) => (region.start, region.end) = (to, to),
                        (Part::Delim, Quote::Body) => region.quote = Quote::Closed,
                        (_, quote) => {
                            if quote == Quote::Opening {
                                region.quote = Quote::Body;
                                region.start = from;
                            }
                            region.end = to;
                            if part == Part::Gap {
                                region.gaps.push((from, to));
                            }
                        }
                    }
                }
            }
        })?;
        if self.language_comments {
            flush(&mut comment, &mut scan.markers);
        }
        scan.regions.extend(current);
        // An empty line has no run to be in the string, and is still the string's.
        if continued && line.trim_end_matches(['\n', '\r']).is_empty() {
            scan.regions.push(Region {
                depth: open_depth,
                opened: None,
                start: 0,
                end: 0,
                gaps: Vec::new(),
                quote: Quote::Body,
                embedded: opens_inside == Part::Embedded && !self.over,
            });
        }
        Some(scan)
    }

    /// The language a string that opens at `at` is written in: a `language=`
    /// comment before it, or the tag of a template.
    fn language_of(&self, line: &str, at: usize, markers: &mut Vec<(usize, &str)>, pending: &mut Option<Box<str>>) -> Option<&'s SyntaxReference> {
        let named = |word: &str| self.syntaxes.by_word(word).map(|found| found.syntax);
        if let Some(i) = markers.iter().rposition(|(m, _)| *m < at) {
            let (_, word) = markers.remove(i);
            markers.drain(..i);
            *pending = None;
            return named(word);
        }
        if let Some(word) = pending.take() {
            return named(&word);
        }
        if !line[at..].starts_with('`') {
            return None;
        }
        let tagged = |word: &str| {
            let tags = self.tags.iter().filter_map(|entry| entry.split_once('='));
            tags.clone()
                .find(|(tag, _)| tag.trim() == word)
                .or_else(|| {
                    let root = word.split('.').next()?;
                    tags.clone().find(|(tag, _)| tag.trim() == root)
                })
                .and_then(|(_, syntax)| named(syntax.trim()))
        };
        match tag_of(&line[..at])? {
            Tag::Name(word) => tagged(word),
            Tag::Comment(word) => tagged(word).or_else(|| named(word)),
        }
    }

    /// Read the regions of `line`, whose host ops are `ops` from `before`.
    ///
    /// A region open from the line above that does not go on here ends, and
    /// `carry.open` with it. The ops that come back are not applied to any
    /// stack: the caller does that, as it does the host's, because it is also
    /// where they become spans.
    pub fn line(&self, carry: &mut Carry, before: &ScopeStack, line: &str, ops: impl Iterator<Item = (usize, ScopeStackOp)> + Clone) -> Line {
        let doc = (self.markdown.is_some() || self.types.is_some())
            .then(|| doc_text(&self.marks, before, line, ops.clone()))
            .flatten();
        let above = carry.jsdoc.take();
        let types: Vec<Read> = match (&doc, self.types) {
            (Some(text), Some(syntax)) => {
                let body = &line[text.start..text.end];
                let (found, open) = jsdoc_types(body, above.as_ref().map(|t| t.depth));
                let above = above.as_ref().map_or("", |t| t.text.as_str());
                if let (Some(depth), Some(last)) = (open, found.last()) {
                    let tail = &body[last.from..];
                    let text = match last.continued {
                        true => format!("{above} {tail}"),
                        false => tail.to_string(),
                    };
                    carry.jsdoc = (text.len() <= TYPE_REACH).then_some(OpenType { text, depth });
                }
                found
                    .iter()
                    .filter_map(|t| {
                        let before = if t.continued { above } else { "" };
                        self.read_type(syntax, line, before, text.start + t.from, text.start + t.to)
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        let doc = doc.filter(|_| self.markdown.is_some());
        let open_string = matches!(carry.open.as_ref().map(|r| &r.kind), Some(Kind::Str { done: false, .. }));
        let scanning = open_string
            || (!self.tags.is_empty() && line.contains('`'))
            || (self.language_comments && (carry.marker.is_some() || line.contains("language")));
        let mut scan = if scanning { self.scan(before, line, ops).unwrap_or_default() } else { Scan::default() };
        let carried_doc = matches!(carry.open.as_ref().map(|r| &r.kind), Some(Kind::Doc { .. })) && doc.is_some();
        let carried = carried_doc || match carry.open.as_ref().map(|r| &r.kind) {
            Some(Kind::Str { depth, done: false }) => scan
                .regions
                .first()
                .is_some_and(|r| r.opened.is_none() && r.depth == *depth && !r.embedded),
            _ => false,
        };
        if !carried {
            carry.open = None;
        }

        let mut pending = carry.marker.take();
        let mut markers = std::mem::take(&mut scan.markers);
        let mut found: Vec<(usize, Found<'_>)> = Vec::new();
        if let Some(doc) = doc {
            found.push((doc.first, Found::Doc(doc)));
        }
        for region in &scan.regions {
            match region.opened {
                None if carried && !carried_doc => found.push((region.start, Found::Str(region, None))),
                None => {}
                Some(at) => {
                    let syntax = self.language_of(line, at, &mut markers, &mut pending);
                    if let Some(syntax) = syntax.filter(|_| !region.embedded) {
                        found.push((at, Found::Str(region, Some(syntax))));
                    }
                }
            }
        }
        // A comment no string took waits for the next line, unless it trails
        // code, and so does one from above while nothing but comments and blanks came between.
        carry.marker = match markers.last() {
            Some((at, word)) => scan.code.is_none_or(|code| code > *at).then(|| Box::from(*word)),
            None => pending.filter(|_| scan.code.is_none()),
        };
        found.sort_by_key(|(at, _)| *at);

        let mut out = Line::default();
        let count = found.len();
        for (index, (_, found)) in found.into_iter().enumerate() {
            let last = index + 1 == count;
            let read = match found {
                Found::Doc(text) => {
                    let fresh = !carried_doc;
                    let mut own = match (fresh, self.markdown) {
                        (true, Some(markdown)) => {
                            let indent = line[..text.first].chars().count();
                            Some(Injection::new(markdown, Kind::Doc { fence: None, indent }))
                        }
                        (true, None) => continue,
                        (false, _) => None,
                    };
                    let Some(reading) = own.as_mut().or(carry.open.as_mut()) else { continue };
                    let read = self.read_doc(reading, line, &text);
                    self.take(read, own, fresh, last, &mut out, carry)
                }
                Found::Str(region, syntax) => {
                    let done = region.quote == Quote::Closed;
                    let mut own = syntax.map(|syntax| Injection::new(syntax, Kind::Str { depth: region.depth, done }));
                    let fresh = own.is_some();
                    let Some(reading) = own.as_mut().or(carry.open.as_mut()) else { continue };
                    if let Kind::Str { done: was, .. } = &mut reading.kind {
                        *was = done;
                    }
                    let read = self.read_str(reading, line, region);
                    self.take(read, own, fresh && !done, last, &mut out, carry)
                }
            };
            if let Some(read) = read {
                out.reads.push(read);
            }
        }
        // Before an opened read, which goes last.
        let at = out.reads.len() - usize::from(out.reads.last().is_some_and(|r| r.role == Role::Opened));
        out.reads.splice(at..at, types);
        out
    }

    /// Read `line[start..end]` as a TypeScript type, on a parser of its own,
    /// behind `above`: the lines of the same type before this one.
    fn read_type(&self, syntax: &SyntaxReference, line: &str, above: &str, start: usize, end: usize) -> Option<Read> {
        let prime = match above.is_empty() {
            true => "type _ = ".to_string(),
            false => format!("type _ = {above} "),
        };
        let mut reading = Injection::new(syntax, Kind::Str { depth: 0, done: true });
        let body = &line[start..end];
        let mut read = self.parse(&mut reading, line, start, body.chars().count(), format!("{prime}{body}"))?;
        read.skip = prime.chars().count();
        read.role = Role::Closed;
        Some(read)
    }

    /// File a read by whose parser it was: a fresh one that goes on past the
    /// line is the one opened, any other fresh one ends here.
    fn take(&self, read: Option<Read>, own: Option<Injection>, goes_on: bool, last: bool, out: &mut Line, carry: &mut Carry) -> Option<Read> {
        let Some(mut read) = read else {
            // A definition that cannot make progress: the region goes back to
            // being the host's rather than coloured from a state nobody trusts.
            if own.is_none() {
                carry.open = None;
            }
            return None;
        };
        read.role = match own {
            None => Role::Carried,
            Some(reading) if goes_on && last => {
                out.opened = Some(reading);
                Role::Opened
            }
            Some(_) => Role::Closed,
        };
        Some(read)
    }

    /// Hand one line of doc text to Markdown.
    fn read_doc(&self, reading: &mut Injection, line: &str, text: &DocText) -> Option<Read> {
        let Kind::Doc { fence: open, indent } = &mut reading.kind else { return None };
        let body = &line[text.start..text.end];
        let skip = match text.marked {
            true => body.strip_prefix(' ').map_or(0, |_| 1),
            false => body.bytes().take(*indent).take_while(|c| matches!(c, b' ' | b'\t')).count(),
        };
        let start = text.start + skip;
        let body = &line[start..text.end];
        let mut fed = String::with_capacity(body.len() + 8);
        fed.push_str(body);
        if let Some((mark, len, info)) = fence(body) {
            match *open {
                Some((was, at_least)) => {
                    if mark == was && len >= at_least && info.trim().is_empty() {
                        *open = None;
                    }
                }
                None => {
                    *open = Some((mark, len));
                    if info.trim().is_empty()
                        && let Some(tag) = self.tag
                    {
                        fed.push_str(tag);
                    }
                }
            }
        }
        self.parse(reading, line, start, body.chars().count(), fed)
    }

    /// Hand one line of a string's content to its language, `${…}` blanked.
    fn read_str(&self, reading: &mut Injection, line: &str, region: &Region) -> Option<Read> {
        let mut fed = String::with_capacity(region.end - region.start + 1);
        let mut at = region.start;
        for &(from, to) in &region.gaps {
            fed.push_str(&line[at..from]);
            fed.extend(std::iter::repeat_n(' ', line[from..to].chars().count()));
            at = to;
        }
        fed.push_str(&line[at..region.end]);
        let chars = fed.chars().count();
        self.parse(reading, line, region.start, chars, fed)
    }

    fn parse(&self, reading: &mut Injection, line: &str, start: usize, chars: usize, mut fed: String) -> Option<Read> {
        fed.push('\n');
        let output = reading.state.parse_line(&fed, self.set).ok()?;
        reading.count += 1;
        Some(Read {
            column: line[..start].chars().count(),
            chars,
            skip: 0,
            fed,
            output,
            count: reading.count,
            role: Role::Carried,
        })
    }
}

/// A JSDoc type on one line of doc text, as a byte range inside its braces.
struct Type {
    from: usize,
    to: usize,
    /// Whether it goes on from the line above.
    continued: bool,
}

/// The types in one line of doc text: a `{` straight after a block tag
/// (`@param {…}`), and first the rest of one open from above at `depth`. Not
/// `{@link …}`. The last runs to the end of the line when it does not close
/// there, and the depth it is left at comes back with it.
fn jsdoc_types(text: &str, depth: Option<usize>) -> (Vec<Type>, Option<usize>) {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut at = 0;
    if let Some(depth) = depth {
        match close_of(text, 0, depth) {
            Ok(close) => {
                out.push(Type { from: 0, to: close, continued: true });
                at = close + 1;
            }
            Err(depth) => {
                out.push(Type { from: 0, to: text.len(), continued: true });
                return (out, Some(depth));
            }
        }
    }
    while let Some(found) = text[at..].find('@') {
        let tag = at + found;
        at = tag + 1;
        if tag > 0 && !bytes[tag - 1].is_ascii_whitespace() {
            continue;
        }
        let name = text[at..].bytes().take_while(|b| b.is_ascii_alphanumeric()).count();
        let after = at + name;
        let open = after + text[after..].bytes().take_while(|b| matches!(b, b' ' | b'\t')).count();
        // `@see {@link Foo}` is an inline tag, not a type.
        if name == 0 || open == after || bytes.get(open) != Some(&b'{') || bytes.get(open + 1) == Some(&b'@') {
            continue;
        }
        match close_of(text, open + 1, 1) {
            Ok(close) => {
                out.push(Type { from: open + 1, to: close, continued: false });
                at = close + 1;
            }
            Err(depth) => {
                out.push(Type { from: open + 1, to: text.len(), continued: false });
                return (out, Some(depth));
            }
        }
    }
    (out, None)
}

/// Where the brace closing one `depth` deep is, from `from`; or the depth the
/// text ends at.
pub(super) fn close_of(text: &str, from: usize, mut depth: usize) -> Result<usize, usize> {
    for (i, c) in text[from..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(from + i);
                }
            }
            _ => {}
        }
    }
    Err(depth)
}

/// Spans of the text a region's parser was given, moved to where that text is
/// on the line and cut at what the line holds.
pub fn placed(spans: &[Span], read: &Read) -> Box<[Span]> {
    let (column, chars, skip) = (read.column as u32, read.chars as u32, read.skip as u32);
    spans
        .iter()
        .filter(|s| s.start < skip + chars && s.end > skip)
        .map(|s| Span {
            start: s.start.max(skip) - skip + column,
            end: s.end.min(skip + chars) - skip + column,
            scope: s.scope,
        })
        .collect()
}

/// The host's spans with a region's laid over them: where both cover a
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

    /// A script of a page is its lines, with the others of its language beside.
    #[test]
    fn a_script_of_a_page_is_a_block() {
        let page = "<html>\n<script src=\"x.js\"></script>\n<SCRIPT type=\"module\">\nlet a = '<b>';\n</script>\n<p>\n\
            <script type=\"text/template\">\n<i>\n</script><script>\na;\n</script>\n<script type=\"application/ld+json\">\n{}\n</script>\n<script lang=\"ts\">\nlet b";
        let text = ropey::Rope::from_str(page);
        let at = |line| script_at(&text, line).map(|block| (block.language, block.lines, block.beside.first().cloned()));
        let expected = [
            (3, Some((crate::syntax::Language::JavaScript, 3..4, Some(9..10)))),
            (9, Some((crate::syntax::Language::JavaScript, 9..10, Some(3..4)))),
            (12, Some((crate::syntax::Language::Json, 12..13, None))),
            (15, Some((crate::syntax::Language::TypeScript, 15..16, None))),
        ];
        for line in 0..16 {
            let wanted = expected.iter().find(|(at, _)| *at == line).and_then(|(_, block)| block.clone());
            assert_eq!(at(line), wanted, "{line}");
        }
    }

    #[test]
    fn a_line_of_markdown_is_in_the_block_around_it() {
        use crate::syntax::Language;
        let text = ropey::Rope::from_str("a\n```js x=1\none\n\ntwo\n```\nprose\n```\nplain\n```\n- b\n  ~~~~py\n  ```\n  c\n  ~~~~\n```rust\nopen\n");
        let at = |line| block_at(&text, line).map(|block| (block.language, block.lines));
        assert_eq!(at(0), None);
        assert_eq!(at(1), None, "the fence is not the code");
        assert_eq!([at(2), at(3), at(4)], [Some((Language::JavaScript, 2..5)), Some((Language::JavaScript, 2..5)), Some((Language::JavaScript, 2..5))]);
        assert_eq!([at(5), at(6), at(8)], [None, None, None]);
        assert_eq!(at(16), Some((Language::Rust, 16..18)), "no end yet");
        // Those whose files end as another's do have none of their own.
        for language in Language::ALL.iter().filter(|language| **language == Language::PlainText || language.extension() != Language::PlainText.extension()) {
            assert_eq!(Language::from_path(std::path::Path::new(&format!("a.b.{}", language.extension()))), *language);
        }
    }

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
            chars: 3,
            skip: 0,
            fed: "```js\n".into(),
            output: ParseLineOutput::default(),
            count: 1,
            role: Role::Carried,
        };
        let out = placed(&[span(0, 3, 0), span(3, 5, 1)], &read);
        assert_eq!(triples(&out), vec![(3, 6, 0)]);
    }

    #[test]
    fn a_tag_is_the_word_or_the_chain_before_the_backtick() {
        assert_eq!(tag_of("const q = gql"), Some(Tag::Name("gql")));
        assert_eq!(tag_of("const B = styled.div"), Some(Tag::Name("styled.div")));
        assert_eq!(tag_of("const B = styled(Button)"), Some(Tag::Name("styled")));
        assert_eq!(tag_of("const B = styled.input.attrs({ a: f(1) })"), Some(Tag::Name("styled.input.attrs")));
        assert_eq!(tag_of("const q = /* graphql */ "), Some(Tag::Comment("graphql")));
        assert_eq!(tag_of("const q = "), None);
    }

    #[test]
    fn a_jsdoc_type_is_the_braces_after_a_block_tag() {
        let texts = |text: &'static str, depth| {
            let (found, open) = jsdoc_types(text, depth);
            (found.iter().map(|t| &text[t.from..t.to]).collect::<Vec<_>>(), open)
        };
        assert_eq!(texts("@param {string|Map<K, {a: 1}>} name see {@link Foo}", None), (vec!["string|Map<K, {a: 1}>"], None));
        assert_eq!(texts("a@b {c}", None), (vec![], None));
        assert_eq!(texts("@type{x}", None), (vec![], None), "a tag and its type are two words");
        assert_eq!(texts("@see {@link Foo}", None), (vec![], None), "an inline tag is not a type");
        // Over lines: open, still open a level deeper, then closed.
        assert_eq!(texts("@returns {((", None), (vec!["(("], Some(1)));
        assert_eq!(texts("  ) => X) & {", Some(1)), (vec!["  ) => X) & {"], Some(2)));
        assert_eq!(texts("  }} @url x", Some(2)), (vec!["  }"], None));
    }

    #[test]
    fn a_primed_read_loses_its_prime() {
        let read = Read {
            column: 10,
            chars: 6,
            skip: 9,
            fed: "type _ = string\n".into(),
            output: ParseLineOutput::default(),
            count: 1,
            role: Role::Closed,
        };
        let out = placed(&[span(0, 4, 0), span(9, 15, 1), span(15, 16, 2)], &read);
        assert_eq!(triples(&out), vec![(10, 16, 1)]);
    }

    #[test]
    fn a_language_comment_names_one_word() {
        assert_eq!(marker(" language=sql"), Some((1, "sql")));
        assert_eq!(marker(" language = GraphQL */"), Some((1, "GraphQL")));
        assert_eq!(marker(" language="), None);
        assert_eq!(marker(" the language of it"), None);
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
        let text = doc_text(&marks, &before, " * text\n", ops.iter().cloned()).unwrap();
        assert_eq!(text, DocText { first: 0, start: 2, end: 7, marked: true });
    }

    #[test]
    fn an_empty_line_inside_a_doc_comment_is_doc_text() {
        let marks = Marks::new().unwrap();
        let (before, _) = jsdoc_line();
        assert_eq!(doc_text(&marks, &before, "\n", std::iter::empty()), Some(DocText { first: 0, start: 0, end: 0, marked: false }));
    }

    #[test]
    fn a_line_outside_any_doc_comment_has_no_doc_text() {
        let marks = Marks::new().unwrap();
        let mut before = ScopeStack::new();
        before.push(Scope::new("source.js").unwrap());
        assert_eq!(doc_text(&marks, &before, "let x = 1\n", std::iter::empty()), None);
    }

    #[test]
    fn a_line_of_nothing_but_the_marker_is_an_empty_line() {
        let marks = Marks::new().unwrap();
        let (before, ops) = jsdoc_line();
        let text = doc_text(&marks, &before, " *\n", ops.iter().cloned()).unwrap();
        assert_eq!((text.start, text.end), (2, 2));
    }
}

