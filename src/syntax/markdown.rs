//! What a language server says, as a document a popup can show.
//!
//! Hover replies are markdown: a fenced signature, a rule, then prose. The
//! popup shows them in a real document, so this turns that markdown into *text
//! plus what the text is* — fenced blocks keep the language they were tagged
//! with, a word between backticks is code in the language of the file, and
//! the marks that said so are gone. Nothing here draws: the highlight worker
//! colours what is named here, and the editor paints it.
//!
//! Bounded on purpose: a document that is only ever read in a popup is capped,
//! so an enthusiastic server cannot hand us a megabyte of prose to lay out.

use std::borrow::Cow;

use pulldown_cmark::{Alignment, BrokenLink, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};
use super::jsdoc::{Head, unmargined};
use unicode_width::UnicodeWidthStr;

use super::{Emphasis, Inline, Language, Link, Segment, signature};

/// Lines a hover document may hold. Past this it is cut, with a marker.
pub const MAX_LINES: usize = 400;
/// Characters a paragraph may reach before what follows starts a line of its
/// own: a line is laid out end to end on every frame it is on screen.
pub const MAX_PARAGRAPH: usize = 2_000;
/// Characters the whole document may hold. A paragraph is one line however
/// long, so `MAX_LINES` alone bounds nothing.
pub const MAX_CHARS: usize = 80_000;
/// How wide a table may be and still have its columns lined up. A wider one
/// would be broken by the box, and a column cut in half is not a column.
const MAX_TABLE: usize = 100;

/// What a popup shows, and what each part of it is. All of it in lines and
/// character columns of `text`, sorted by line.
#[derive(Default)]
pub struct Rendered {
    pub text: String,
    pub segments: Vec<Segment>,
    pub emphasis: Vec<Emphasis>,
    /// The words of a `[text](url)`, and what they pointed at.
    pub links: Vec<Link>,
    /// Lines that were a `---`: empty in the text, drawn as a line across.
    pub rules: Vec<usize>,
    /// How far in the rows a line wraps to start, for the lines that say.
    pub hangs: Vec<(usize, u32)>,
}

/// Turn markdown into the text a popup shows and what is said about it.
///
/// `default` is the language of the file the hover came from: an untagged code
/// fence in a Rust hover is Rust, which is exactly what most servers emit, and
/// so is what is between backticks.
///
/// `code_width` is how wide a line of *code* may be. Prose is left as long as
/// it is — the box it lands in decides where it breaks — and code is read by
/// its shape: broken at its brackets. `None` leaves code exactly as it arrived.
pub fn render(markdown: &str, default: Language, code_width: Option<usize>) -> Rendered {
    render_beside(markdown, default, code_width, None)
}

/// The same, with the tags of the comment the answer came from, where it was
/// found.
pub fn render_beside(markdown: &str, default: Language, code_width: Option<usize>, written: Option<&[Head]>) -> Rendered {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    // `[`Vec`]` with nothing to say where it points is a name in brackets.
    let names = |link: BrokenLink| link.reference.starts_with('`').then(|| (CowStr::from(""), CowStr::from("")));
    let markdown = as_commented(markdown, default, code_width, written);
    let events: Vec<Event> = Parser::new_with_broken_link_callback(&markdown, options, Some(names)).collect();
    let mut page = Page { default, code_width, ..Page::default() };
    for (at, event) in events.iter().enumerate() {
        if page.lines.len() >= MAX_LINES || page.written >= MAX_CHARS {
            page.end_line();
            page.lines.push("…".into());
            break;
        }
        page.take(event, &events[at + 1..]);
    }
    page.finish()
}

/// The fence of lines that are a documentation comment's.
const COMMENT_FENCE: &str = "documentation-comment";
/// What a run of code between backticks starts with when it is the head of such
/// a line, which no server writes.
const HEAD: char = '\u{e000}';
/// How long the head of a tag may be before it is laid out as code is.
const MAX_HEAD: usize = 80;
/// How long a type the signature gives may be and still be said by the tag too.
const MAX_SAID: usize = 60;

/// The tags of a JSDoc comment as they were written.
///
/// TypeScript takes them apart: a `@param` loses its type, a `@template`'s goes
/// after the name, a `@returns` that is only a type leaves an empty paragraph,
/// and a type over lines keeps the comment's ` * ` before each, which Markdown
/// makes a list of. What was lost is in the comment, `written`; without it, a
/// JavaScript signature has the types, which it got from there.
fn as_commented<'m>(markdown: &'m str, default: Language, width: Option<usize>, written: Option<&[Head]>) -> Cow<'m, str> {
    let script = default.is_script();
    if !script || (written.is_none() && !markdown.contains("*@")) {
        return Cow::Borrowed(markdown);
    }
    let signature = markdown.split("```").nth(1).and_then(|block| block.split_once('\n')).map_or("", |(_, code)| code);
    let declared = match default {
        Language::JavaScript if written.is_none() => signature::declared(signature),
        _ => signature::Declared::default(),
    };
    let worth_saying = |is: &&String| is.as_str() != "any" && is.chars().count() <= MAX_SAID;
    let returns = declared.returns.as_ref().filter(worth_saying);
    let mut out = String::with_capacity(markdown.len() * 2);
    let mut unsaid = written.unwrap_or_default();
    let (mut in_code, mut at) = (false, 0);
    while at < markdown.len() {
        let end = markdown[at..].find('\n').map_or(markdown.len(), |n| at + n + 1);
        let line = &markdown[at..end];
        in_code ^= line.trim_start().starts_with("```");
        let tag = line.strip_prefix("*@").filter(|_| !in_code).and_then(|rest| rest.split_once('*'));
        let Some((word, _)) = tag.filter(|(word, _)| word.chars().all(char::is_alphanumeric)) else {
            // The empty paragraph a bare `@returns {T}` leaves among the tags.
            let bare = line == "  \n" && !in_code && out.ends_with("\n\n") && !markdown.contains("*@return");
            match returns.filter(|_| bare) {
                Some(is) => put_head(&mut out, &format!("@returns {{{is}}}"), width),
                None => out.push_str(line),
            }
            at = end;
            continue;
        };
        let mut head = None;
        if written.is_some() {
            let Some(found) = unsaid.iter().position(|head| head.word == word) else {
                // Another comment than the one the answer is from.
                return as_commented(markdown, default, width, None);
            };
            put_returns(&mut out, &unsaid[..found], width);
            head = Some(&unsaid[found]);
            unsaid = &unsaid[found + 1..];
        }
        let mut rest = &markdown[at + word.len() + 3..];
        let mut name = None;
        if let Some((named, after)) = rest.strip_prefix(" `").and_then(|rest| rest.split_once('`'))
            && matches!(word, "param" | "template" | "extends" | "augments")
        {
            (name, rest) = (Some(named.to_string()), after);
        }
        let typed = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '—');
        let from = markdown.len() - typed.len() + 1;
        let close = match typed.starts_with('{') && !typed.starts_with("{@") {
            true => super::embed::close_of(markdown, from, 1).ok(),
            false => None,
        };
        let mut is = None;
        if let Some(close) = close {
            is = Some(unmargined(&markdown[from..close]));
            rest = &markdown[close + 1..];
        } else if let Some(head) = head {
            is = head.is.clone();
        } else if word == "param"
            && let Some((_, optional, says)) = declared.arguments.iter().find(|(argument, ..)| Some(argument) == name.as_ref())
        {
            is = Some(says.clone()).filter(|says| worth_saying(&says));
            name = name.map(|name| if *optional && is.is_some() { format!("[{name}]") } else { name });
        } else if matches!(word, "returns" | "return") {
            is = returns.cloned();
        }
        if let Some(bracketed) = head.and_then(|head| head.bracketed.as_ref()) {
            name = name.map(|_| bracketed.clone());
        }
        // A long type is not worth reading twice.
        if word != "type" || !is.as_ref().is_some_and(|is| is.contains('\n') && says(signature, is)) {
            let is = is.map(|is| format!(" {{{is}}}")).unwrap_or_default();
            let name = name.map(|name| format!(" {name}")).unwrap_or_default();
            put_head(&mut out, &format!("@{word}{is}{name}"), width);
        }
        if let Some(said) = rest.strip_prefix(" — ") {
            out.push(' ');
            rest = said;
        }
        at = markdown.len() - rest.len();
        // What follows on the line is this tag's, whatever it starts with.
        let end = markdown[at..].find('\n').map_or(markdown.len(), |n| at + n + 1);
        out.push_str(&markdown[at..end]);
        at = end;
    }
    put_returns(&mut out, unsaid, width);
    Cow::Owned(out)
}

/// Write the `@returns {T}` among tags the answer went past: one with no words
/// is left out of it.
fn put_returns(out: &mut String, passed: &[Head], width: Option<usize>) {
    for head in passed.iter().filter(|head| matches!(head.word.as_str(), "returns" | "return")) {
        if let Some(is) = &head.is {
            put_head(out, &format!("@{} {{{is}}}", head.word), width);
        }
    }
}

/// Write the head of a tag as Markdown will hand it back, a paragraph's start.
fn put_head(out: &mut String, head: &str, width: Option<usize>) {
    if !out.is_empty() && !out.ends_with("\n\n") {
        out.push_str("\n\n");
    }
    let long = head.chars().count() > MAX_HEAD;
    let head = match width.filter(|_| long && !head.contains('\n')) {
        Some(width) => signature::broken(head, width, Language::TypeScript, false).join("\n"),
        None => head.to_string(),
    };
    match head.contains('\n') || head.contains("``") {
        true => out.push_str(&format!("```{COMMENT_FENCE}\n{head}\n```\n\n")),
        false => out.push_str(&format!("``{HEAD}{head} ``")),
    }
}

/// Whether a signature gives its name this very type, however either is laid out.
fn says(signature: &str, code: &str) -> bool {
    let bare = |text: &str| text.chars().filter(|c| !c.is_whitespace() && !matches!(c, ',' | ';')).collect::<String>();
    let (signature, wanted) = (bare(signature), format!(":{}", bare(code)));
    signature
        .find(&wanted)
        .map(|at| &signature[at + wanted.len()..])
        .is_some_and(|rest| rest.is_empty() || rest.starts_with("import") || rest.starts_with("export"))
}

/// What a tag is where the comment it came from is not one we can write again.
pub const DOC_TAG: &str = "source.js comment.block.documentation.js entity.other.attribute-name.documentation.js";

/// Something said about a run of characters.
#[derive(Clone, Debug)]
enum Mark {
    Strong,
    Slanted,
    Link(String),
    /// What it is, and the language to read it in when it is code.
    Scoped(&'static str, Option<Language>),
}

/// A line being written, with the marks on it.
#[derive(Clone, Default)]
struct Line {
    text: String,
    len: usize,
    marks: Vec<(usize, usize, Mark)>,
}

impl Line {
    fn push(&mut self, text: &str) -> (usize, usize) {
        let start = self.len;
        self.text.push_str(text);
        self.len += text.chars().count();
        (start, self.len)
    }

    fn mark(&mut self, (start, end): (usize, usize), mark: Mark) {
        if end > start {
            self.marks.push((start, end, mark));
        }
    }

    fn append(&mut self, other: &Line) {
        let (at, _) = self.push(&other.text);
        self.marks.extend(other.marks.iter().map(|(s, e, mark)| (at + s, at + e, mark.clone())));
    }
}

/// What the lines being written are inside of, and so start with.
enum Around {
    Quote,
    /// The bullet or number, until the first line has taken it, and its width.
    Item(Option<String>, usize),
}

#[derive(Default)]
struct Table {
    columns: Vec<Alignment>,
    rows: Vec<Vec<Line>>,
}

#[derive(Default)]
struct Page {
    default: Language,
    code_width: Option<usize>,
    lines: Vec<String>,
    written: usize,
    segments: Vec<Segment>,
    emphasis: Vec<Emphasis>,
    links: Vec<Link>,
    rules: Vec<usize>,
    hangs: Vec<(usize, u32)>,
    /// Marks on the prose since the last block of code, and its first line.
    inline: Vec<Inline>,
    prose_from: usize,
    /// The line being written, and how much of it is what it starts with.
    line: Option<(Line, usize)>,
    around: Vec<Around>,
    /// The next number of each list open, `None` for bullets.
    lists: Vec<Option<u64>>,
    /// What the text now arriving is inside of, innermost last.
    styles: Vec<Style>,
    /// Between a `<code>` and its end.
    code_tag: bool,
    /// A block of HTML so far, which arrives a line at a time and has tags and
    /// comments that go over them.
    html_block: Option<String>,
    /// An image whose words are not worth showing.
    hidden: usize,
    /// The code of a block, and the tag it carried.
    code: Option<(String, String)>,
    /// How far into the answer it is: what code comes before any prose about it
    /// is the signature, and what comes after is an example.
    signed: Signed,
    table: Option<Table>,
    /// The last block was a `@param` or its like.
    after_tag: bool,
    /// The prose being written is a line of a documentation comment.
    comment: bool,
}

#[derive(Default, PartialEq)]
enum Signed {
    #[default]
    Before,
    During,
    After,
}

#[derive(Clone, PartialEq)]
enum Style {
    Heading,
    Strong,
    Slanted,
    /// A documentation tag: `@param`.
    Tag,
    Link(String),
}

impl Page {
    fn take(&mut self, event: &Event, next: &[Event]) {
        match event {
            Event::Start(tag) => self.start(tag, next),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(text),
                None if self.code_tag => self.code_run(text),
                None => self.text(text),
            },
            Event::Code(code) => match code.strip_prefix(HEAD) {
                Some(head) => self.write(head.trim_end(), None),
                None => self.code_run(code),
            },
            Event::Html(html) | Event::InlineHtml(html) => match &mut self.html_block {
                Some(block) => block.push_str(html),
                None => self.html(html),
            },
            Event::SoftBreak => match self.line.as_ref().is_some_and(|(line, _)| line.len >= MAX_PARAGRAPH) {
                true => self.end_line(),
                false => self.text(" "),
            },
            Event::HardBreak => self.end_line(),
            Event::Rule => self.rule(),
            Event::TaskListMarker(done) => self.text(if *done { "[x] " } else { "[ ] " }),
            Event::FootnoteReference(name) => self.text(name),
            Event::InlineMath(text) | Event::DisplayMath(text) => self.text(text),
        }
    }

    fn start(&mut self, tag: &Tag, next: &[Event]) {
        if self.signed == Signed::During && matches!(tag, Tag::Paragraph | Tag::Heading { .. } | Tag::List(_)) {
            self.signed = Signed::After;
        }
        match tag {
            Tag::Paragraph => {
                // Tags are a list: no blank line between one and the next.
                let head = matches!(next, [Event::Code(code), ..] if code.starts_with(HEAD));
                let is_tag = head
                    || matches!(next, [Event::Start(Tag::Emphasis), Event::Text(word), ..] if word.starts_with('@'))
                    || matches!(next, [Event::Text(word), ..] if word.starts_with('@'));
                let listed = is_tag && self.after_tag;
                self.block(!listed);
                self.after_tag = is_tag;
                if head {
                    self.end_prose();
                    self.comment = true;
                }
            }
            Tag::Heading { .. } => {
                self.block(true);
                self.styles.push(Style::Heading);
            }
            Tag::HtmlBlock => {
                self.block(true);
                self.html_block = Some(String::new());
            }
            Tag::BlockQuote(_) => {
                self.block(true);
                self.around.push(Around::Quote);
            }
            Tag::CodeBlock(kind) => {
                let tag = match kind {
                    CodeBlockKind::Fenced(info) if &**info == COMMENT_FENCE => COMMENT_FENCE,
                    CodeBlockKind::Fenced(info) => fence_tag(info),
                    CodeBlockKind::Indented => "",
                };
                let comment = tag == COMMENT_FENCE;
                self.block(!(self.after_tag && comment));
                self.after_tag = comment;
                self.code = Some((tag.to_string(), String::new()));
            }
            Tag::List(first) => {
                // One inside an item goes on under it.
                self.block(self.lists.is_empty());
                self.lists.push(*first);
            }
            Tag::Item => {
                self.end_line();
                let marker = match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}. ", *number - 1)
                    }
                    _ => "• ".to_string(),
                };
                let width = marker.width();
                self.around.push(Around::Item(Some(marker), width));
            }
            Tag::Table(columns) => {
                self.block(true);
                self.table = Some(Table { columns: columns.clone(), rows: Vec::new() });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = &mut self.table {
                    table.rows.push(Vec::new());
                }
            }
            Tag::TableCell => self.line = Some((Line::default(), 0)),
            Tag::Strong => self.styles.push(Style::Strong),
            Tag::Emphasis => {
                let is_tag = matches!(next, [Event::Text(word), ..] if word.starts_with('@'));
                self.styles.push(if is_tag { Style::Tag } else { Style::Slanted });
            }
            Tag::Link { dest_url, .. } => self.styles.push(Style::Link(dest_url.to_string())),
            Tag::Image { dest_url, .. } => {
                self.styles.push(Style::Link(dest_url.to_string()));
                // A picture carried in the answer is decoration, and so is its name.
                if self.hidden > 0 || dest_url.starts_with("data:") {
                    self.hidden += 1;
                }
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: &TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::HtmlBlock => {
                if let Some(block) = self.html_block.take() {
                    self.html(&block);
                }
                self.end_line();
                if self.comment {
                    self.end_prose();
                    self.comment = false;
                }
                self.code_tag = false;
            }
            TagEnd::Heading(_) => {
                self.end_line();
                self.styles.pop();
            }
            TagEnd::BlockQuote(_) | TagEnd::Item => {
                self.end_line();
                self.around.pop();
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::CodeBlock => self.end_code(),
            TagEnd::TableCell => {
                if let (Some((cell, _)), Some(table)) = (self.line.take(), &mut self.table)
                    && let Some(row) = table.rows.last_mut()
                {
                    row.push(cell);
                }
            }
            TagEnd::Table => self.end_table(),
            TagEnd::Strong | TagEnd::Emphasis | TagEnd::Link => {
                self.styles.pop();
            }
            TagEnd::Image => {
                self.styles.pop();
                self.hidden = self.hidden.saturating_sub(1);
            }
            _ => {}
        }
    }

    /// Something new starts here: the line before it is over, and there is a
    /// blank one between the two when `apart`.
    fn block(&mut self, apart: bool) {
        self.end_line();
        self.after_tag = false;
        let first_in_item = matches!(self.around.last(), Some(Around::Item(Some(_), _)));
        if apart && !first_in_item && self.lines.last().is_some_and(|line| !line.trim().is_empty()) {
            self.lines.push(String::new());
        }
    }

    /// What a line starts with here: the bars of the quotes it is in, and the
    /// marker of its item or the room one takes.
    fn opening(&mut self) -> Line {
        let mut line = Line::default();
        for around in &mut self.around {
            match around {
                Around::Quote => {
                    let run = line.push("│ ");
                    line.mark(run, Mark::Scoped("comment", None));
                }
                Around::Item(marker, width) => match marker.take() {
                    Some(marker) => {
                        let run = line.push(&marker);
                        line.mark(run, Mark::Scoped("punctuation.definition.list_item.markdown", None));
                    }
                    None => {
                        line.push(&" ".repeat(*width));
                    }
                },
            }
        }
        line
    }

    /// Put words on the line being written, marked with all they are inside of.
    fn write(&mut self, text: &str, code: Option<Mark>) {
        if self.hidden > 0 {
            return;
        }
        let (mut line, opening) = self.line.take().unwrap_or_else(|| {
            let line = self.opening();
            let opening = line.len;
            (line, opening)
        });
        let text = match line.len == opening {
            true if code.is_none() => text.trim_start_matches(' '),
            _ => text,
        };
        // A space nothing breaks at is a space: the box breaks where it must.
        let run = line.push(&text.replace('\u{a0}', " "));
        let mut scope = None;
        for style in &self.styles {
            match style {
                Style::Heading => {
                    line.mark(run, Mark::Strong);
                    scope = Some("markup.heading.markdown entity.name.section.markdown");
                }
                Style::Strong => {
                    line.mark(run, Mark::Strong);
                    scope = scope.or(Some("markup.bold.markdown"));
                }
                Style::Slanted => {
                    line.mark(run, Mark::Slanted);
                    scope = scope.or(Some("markup.italic.markdown"));
                }
                Style::Tag => scope = Some(DOC_TAG),
                Style::Link(url) => {
                    // Only what can be opened: a relative one is relative to
                    // a page that is not here.
                    if url.contains("://") || url.starts_with("www.") {
                        line.mark(run, Mark::Link(url.clone()));
                        scope = Some("markup.underline.link.markdown");
                    }
                }
            }
        }
        if let Some(mark) = code.or(scope.map(|scope| Mark::Scoped(scope, None))) {
            line.mark(run, mark);
        }
        self.line = Some((line, opening));
    }

    fn text(&mut self, text: &str) {
        let text = text.replace('\n', " ");
        let mut rest = text.as_str();
        while let Some((at, _)) = rest.char_indices().nth(MAX_PARAGRAPH) {
            self.write(&rest[..at], None);
            self.end_line();
            rest = &rest[at..];
        }
        self.write(rest, None);
    }

    fn code_run(&mut self, code: &str) {
        let code: String = code.chars().take(MAX_PARAGRAPH).map(|c| if c == '\n' { ' ' } else { c }).collect();
        let language = Some(self.default).filter(|language| *language != Language::PlainText);
        self.write(&code, Some(Mark::Scoped("markup.raw.inline.markdown", language)));
    }

    /// HTML in the prose: the tags that lay text out do so, and anything else
    /// in angle brackets is what somebody wrote — `Vec<T>`.
    fn html(&mut self, html: &str) {
        let mut rest = html;
        while let Some(open) = rest.find('<') {
            if open > 0 {
                self.text(&rest[..open]);
            }
            rest = &rest[open..];
            if let Some(comment) = rest.strip_prefix("<!--") {
                rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
                continue;
            }
            let Some(close) = rest.find('>') else { break };
            let (tag, after) = rest.split_at(close + 1);
            rest = after;
            let inside = tag[1..close].trim_end_matches('/');
            let (closing, inside) = match inside.strip_prefix('/') {
                Some(inside) => (true, inside),
                None => (false, inside),
            };
            let name = inside.split_whitespace().next().unwrap_or("");
            match name.to_ascii_lowercase().as_str() {
                "br" | "p" | "ul" | "ol" => self.end_line(),
                "li" => {
                    self.end_line();
                    if !closing {
                        self.text("• ");
                    }
                }
                "code" | "tt" | "kbd" | "pre" => self.code_tag = !closing,
                "b" | "strong" => self.toggle(Style::Strong, closing),
                "i" | "em" => self.toggle(Style::Slanted, closing),
                "a" | "span" | "sub" | "sup" | "img" => {}
                _ => self.text(tag),
            }
        }
        if !rest.is_empty() {
            self.text(rest);
        }
    }

    fn toggle(&mut self, style: Style, closing: bool) {
        match closing {
            false => self.styles.push(style),
            true => {
                if let Some(at) = self.styles.iter().rposition(|open| *open == style) {
                    self.styles.remove(at);
                }
            }
        }
    }

    /// Put the line being written down. One that turned out to hold nothing
    /// but what a line starts with is not one.
    fn end_line(&mut self) {
        let Some((line, opening)) = self.line.take() else { return };
        if line.text.chars().skip(opening).all(char::is_whitespace) {
            return;
        }
        self.put(line, opening);
    }

    fn put(&mut self, line: Line, hang: usize) {
        let at = self.lines.len();
        let text = line.text.trim_end().to_string();
        let len = text.chars().count();
        for (start, end, mark) in line.marks {
            let end = end.min(len);
            if end <= start {
                continue;
            }
            let (start, end) = (start as u32, end as u32);
            match mark {
                Mark::Strong => self.emphasis.push(Emphasis { line: at, start, end, slanted: false }),
                Mark::Slanted => self.emphasis.push(Emphasis { line: at, start, end, slanted: true }),
                Mark::Link(url) => self.links.push(Link { line: at, start, end, url }),
                Mark::Scoped(scopes, code) => self.inline.push(Inline { line: at, start, end, scopes, code }),
            }
        }
        // What a tag says goes on inside it.
        let hang = if self.comment && text.starts_with('@') { hang + 4 } else { hang };
        if hang > 0 {
            self.hangs.push((at, hang as u32));
        }
        self.written += len;
        self.lines.push(text);
    }

    /// The prose since the last block of code is a segment.
    fn end_prose(&mut self) {
        let (start_line, end_line) = (self.prose_from, self.lines.len());
        if end_line > start_line {
            let inline = std::mem::take(&mut self.inline);
            let language = if self.comment { self.default } else { Language::PlainText };
            self.segments.push(Segment { start_line, end_line, language, comment: self.comment, inline, ..Segment::default() });
        }
        self.prose_from = end_line;
    }

    fn end_code(&mut self) {
        let Some((tag, code)) = self.code.take() else { return };
        let code = code.trim_end();
        if code.trim().is_empty() {
            return;
        }
        if tag == COMMENT_FENCE {
            self.end_prose();
            let room = MAX_LINES.saturating_sub(self.lines.len());
            self.lines.extend(code.lines().take(room).map(str::to_string));
            self.comment = true;
            self.end_prose();
            self.comment = false;
            return;
        }
        let signature = self.signed != Signed::After;
        if self.signed == Signed::Before {
            self.signed = Signed::During;
        }
        let known = match tag.as_str() {
            "" => Some(self.default),
            tag => Language::from_id(tag),
        };
        let language = known.unwrap_or(Language::PlainText);
        self.end_prose();
        let mut start_line = self.lines.len();
        let margin = self.opening();
        let (margin, mut inline) = (margin.text, Vec::new());
        let blank = " ".repeat(margin.chars().count());
        let indent = blank.len();
        let mut reading = signature::Reading::default();
        for raw in code.lines() {
            let raw: String = raw.chars().take(MAX_PARAGRAPH).collect();
            let pieces = match self.code_width {
                Some(width) => signature::broken(&raw, width, language, signature),
                None => vec![raw.trim_end().to_string()],
            };
            for piece in pieces {
                let at = self.lines.len();
                if at >= MAX_LINES {
                    break;
                }
                let lead = if at == self.prose_from { &margin } else { &blank };
                if at == start_line + 1 && signature::starts_over(&self.lines[start_line], &piece, language) {
                    self.segments.push(Segment { start_line, end_line: at, language, ..Segment::default() });
                    start_line = at;
                }
                let (before, note) = signature::split_note(&piece);
                if let Some(note) = note {
                    let start = before.chars().count() + piece[before.len()..].chars().take_while(|c| *c == ' ').count();
                    let (start, end) = (indent + start, indent + start + note.chars().count());
                    inline.push(Inline { line: at, start: start as u32, end: end as u32, scopes: signature::TAG, code: None });
                }
                if at == start_line && indent == 0 {
                    reading = signature::reading(&piece, language, signature);
                    inline.extend(reading.covered.iter().map(|&(start, end, scopes)| Inline {
                        line: at,
                        start: start as u32,
                        end: end as u32,
                        scopes,
                        code: None,
                    }));
                }
                let inner = piece.chars().take_while(|c| *c == ' ').count();
                self.hangs.push((at, (indent + inner + 4) as u32));
                self.written += piece.chars().count();
                self.lines.push(match piece.is_empty() {
                    true => piece,
                    false => format!("{lead}{piece}"),
                });
            }
        }
        self.segments.push(Segment {
            start_line,
            end_line: self.lines.len(),
            language,
            // One this editor has no row for may still have a syntax.
            name: known.is_none().then(|| tag.as_str().into()),
            shadow: reading.shadow.map(Into::into),
            prelude: reading.prelude,
            inline,
            ..Segment::default()
        });
        self.prose_from = self.lines.len();
    }

    /// A rule takes the place of the blank line between what it separates.
    fn rule(&mut self) {
        self.end_line();
        self.after_tag = false;
        match self.lines.last() {
            None => return,
            Some(last) if last.trim().is_empty() => {}
            Some(_) => self.lines.push(String::new()),
        }
        let at = self.lines.len() - 1;
        if self.rules.last() != Some(&at) {
            self.rules.push(at);
        }
    }

    fn end_table(&mut self) {
        let Some(mut table) = self.table.take() else { return };
        table.rows.truncate(MAX_LINES);
        let mut widths = vec![0usize; table.columns.len()];
        for row in &table.rows {
            for (width, cell) in widths.iter_mut().zip(row) {
                *width = (*width).max(cell.text.width());
            }
        }
        const BETWEEN: &str = " │ ";
        let aligned = widths.iter().sum::<usize>() + BETWEEN.width() * widths.len() <= MAX_TABLE;
        for (index, row) in table.rows.iter().enumerate() {
            let mut line = self.opening();
            let opening = line.len;
            for (n, cell) in row.iter().enumerate() {
                if n > 0 {
                    let run = line.push(BETWEEN);
                    line.mark(run, Mark::Scoped("comment", None));
                }
                let spare = match aligned {
                    true => widths.get(n).map_or(0, |width| width.saturating_sub(cell.text.width())),
                    false => 0,
                };
                let before = match table.columns.get(n) {
                    Some(Alignment::Right) => spare,
                    Some(Alignment::Center) => spare / 2,
                    _ => 0,
                };
                line.push(&" ".repeat(before));
                let start = line.len;
                line.append(cell);
                if index == 0 {
                    line.mark((start, line.len), Mark::Strong);
                }
                line.push(&" ".repeat(spare - before));
            }
            self.put(line, opening);
            if index == 0 && aligned {
                let mut line = self.opening();
                let bars: Vec<String> = widths.iter().map(|width| "─".repeat(*width)).collect();
                let run = line.push(&bars.join("─┼─"));
                line.mark(run, Mark::Scoped("comment", None));
                self.put(line, opening);
            }
        }
    }

    fn finish(mut self) -> Rendered {
        self.end_line();
        // Nothing dangling at the end: a rule under everything separates it
        // from nothing.
        while self.lines.last().is_some_and(|line| line.trim().is_empty()) {
            self.lines.pop();
        }
        let count = self.lines.len();
        self.rules.retain(|rule| *rule < count);
        self.end_prose();
        Rendered {
            text: self.lines.join("\n"),
            segments: self.segments,
            emphasis: self.emphasis,
            links: self.links,
            rules: self.rules,
            hangs: self.hangs,
        }
    }
}

/// The language in what follows a fence: one word, `rust` in `rust,ignore`.
/// Words that only say how rustdoc treats a block name no language.
pub fn fence_tag(info: &str) -> &str {
    let tag = info.trim().split(|c: char| c == ',' || c == '{' || c.is_whitespace()).next().unwrap_or("");
    match tag {
        "ignore" | "no_run" | "should_panic" | "compile_fail" => "",
        tag => tag,
    }
}

/// Plain text as the markdown that reads the same: `__init__` in a complaint is
/// a name, and a line ends where it ends. What is between backticks is code
/// there as here.
pub fn as_written(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(line_as_written).collect();
    let mut out = String::with_capacity(text.len());
    for (n, line) in lines.iter().enumerate() {
        out.push_str(line);
        if let Some(next) = lines.get(n + 1) {
            // A backslash before the end of a line ends it, inside a paragraph.
            out.push_str(if line.is_empty() || next.is_empty() { "\n" } else { "\\\n" });
        }
    }
    out
}

fn line_as_written(line: &str) -> String {
    let body = line.trim();
    let mut out = String::with_capacity(line.len());
    if body.is_empty() {
        return out;
    }
    // Indentation is part of how it reads, and markdown has its own idea of it.
    let indent = line.chars().take_while(|c| c.is_whitespace()).count();
    out.push_str(&"&nbsp;".repeat(indent));
    let digits = body.bytes().take_while(u8::is_ascii_digit).count();
    let mut pieces = body.split('`').enumerate().peekable();
    let mut at = 0;
    while let Some((n, piece)) = pieces.next() {
        // One that nothing closes opens nothing.
        let code = n % 2 == 1 && pieces.peek().is_some();
        if n > 0 {
            out.push_str(if n % 2 == 1 && !code { "\\`" } else { "`" });
            at += 1;
        }
        for c in piece.chars() {
            let opens_a_block = (at == 0 && matches!(c, '-' | '+' | '=')) || (at == digits && digits > 0 && matches!(c, '.' | ')'));
            if !code && (opens_a_block || matches!(c, '*' | '_' | '[' | ']' | '<' | '>' | '#' | '~' | '|' | '\\' | '&')) {
                out.push('\\');
            }
            out.push(c);
            at += c.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape every server sends: a fenced signature, a rule, then prose.
    /// The fence keeps its own language and the prose is markdown, or the
    /// signature would be coloured as documentation.
    #[test]
    fn a_fenced_signature_keeps_its_language() {
        let Rendered { text, segments, .. } = render(
            "```rust\npub fn open(path: &Path) -> Result<File>\n```\n\n---\n\nOpens a file.",
            Language::PlainText,
            None,
        );
        assert!(text.starts_with("pub fn open"), "{text:?}");
        assert!(!text.contains("```"));
        assert_eq!(segments[0].language, Language::Rust);
        assert_eq!((segments[0].start_line, segments[0].end_line), (0, 1));
        assert_eq!(segments[1].language, Language::PlainText);
        // Every line is covered exactly once, in order.
        let lines = text.lines().count();
        assert_eq!(segments.last().unwrap().end_line, lines);
        for pair in segments.windows(2) {
            assert_eq!(pair[0].end_line, pair[1].start_line);
        }
    }

    /// Code and the prose about it never touch: there is a blank line under
    /// every fence, whether or not the server left one there.
    #[test]
    fn a_code_block_is_followed_by_a_blank_line() {
        let text = render("```rust\nfn f()\n```\nOpens a file.", Language::Rust, None).text;
        assert_eq!(text, "fn f()\n\nOpens a file.");
        // One blank line, not two, when the server sent one of its own.
        let text = render("```rust\nfn f()\n```\n\nOpens a file.", Language::Rust, None).text;
        assert_eq!(text, "fn f()\n\nOpens a file.");
        // And none dangling when the block is the whole answer.
        assert_eq!(render("```rust\nfn f()\n```\n", Language::Rust, None).text, "fn f()");
    }

    /// An untagged fence is the language of the file that was hovered — which
    /// is what pyright, gopls and half the others emit.
    #[test]
    fn an_untagged_fence_falls_back_to_the_file() {
        let segments = render("```\ndef f(x): ...\n```", Language::Python, None).segments;
        assert_eq!(segments[0].language, Language::Python);
    }

    fn shown(markdown: &str) -> String {
        render(markdown, Language::Rust, None).text
    }

    /// What is named outright, as its words and what they are.
    fn named(rendered: &Rendered) -> Vec<(String, &'static str)> {
        let lines: Vec<&str> = rendered.text.lines().collect();
        let inline = rendered.segments.iter().flat_map(|segment| &segment.inline);
        inline
            .map(|run| {
                let words = lines[run.line].chars().take(run.end as usize).skip(run.start as usize).collect();
                (words, run.scopes)
            })
            .collect()
    }

    #[test]
    fn markup_leaves_the_text() {
        assert_eq!(shown("a **bold** and `code` word"), "a bold and code word");
        assert_eq!(shown("see [the docs](http://x/y) now"), "see the docs now");
        assert_eq!(shown("# Heading"), "Heading");
        assert_eq!(shown("- a list *item*\n  - inside\n\n3. three\n4. four"), "• a list item\n  • inside\n\n3. three\n4. four");
        assert_eq!(shown("> quoted\n> on"), "│ quoted on");
        assert_eq!(shown(r"a \* literal, &lt;b&gt;&nbsp;c"), "a * literal, <b> c");
        // An underscore inside a word is part of the word.
        assert_eq!(shown("call some_function()"), "call some_function()");
        assert_eq!(shown("one<br>two, a Vec<T> <b>three</b>"), "one\ntwo, a Vec<T> three");
    }

    /// A trait named over its method is a declaration of its own, and what a
    /// server counts after one is not code.
    #[test]
    fn a_method_under_its_trait_is_read_on_its_own() {
        let segments = render("```rust\npub trait Iterator\npub fn collect<B>(self) -> B\nwhere\n    B: X,\n```", Language::Rust, None).segments;
        let runs: Vec<(usize, usize)> = segments.iter().map(|s| (s.start_line, s.end_line)).collect();
        assert_eq!(runs, [(0, 1), (1, 4)]);
        let rendered = render("```ts\nfunction f(): void (+1 overload)\n```", Language::TypeScript, None);
        assert_eq!(named(&rendered), [("(+1 overload)".to_string(), signature::TAG)]);
    }

    /// What is between backticks is what it says, marks and brackets included,
    /// and is code in the language of the file.
    #[test]
    fn code_in_prose_is_code() {
        assert_eq!(shown("`v[0]` is **bold**, `**kwargs` is not"), "v[0] is bold, **kwargs is not");
        assert_eq!(shown(r"`a\*b` and ``a`b``"), r"a\*b and a`b");
        let rendered = render("## A `Vec<u8>` of [`Some`]", Language::Rust, None);
        assert_eq!(rendered.text, "A Vec<u8> of Some");
        assert_eq!(
            named(&rendered).into_iter().filter(|(_, scopes)| scopes.contains("raw")).map(|(words, _)| words).collect::<Vec<_>>(),
            ["Vec<u8>", "Some"]
        );
        assert!(rendered.segments[0].inline.iter().any(|run| run.code == Some(Language::Rust)));
    }

    /// The answer a stylesheet's server gives, picture and all.
    #[test]
    fn a_picture_in_the_answer_is_left_out() {
        let text = shown("![Baseline icon](data:image/svg+xml;base64,AAAA) _Widely available_\n\nSyntax: \\[ &lt;a&gt; || &lt;b&gt; \\]");
        assert_eq!(text, "Widely available\n\nSyntax: [ <a> || <b> ]");
        assert_eq!(shown("above\n\n![x](data:image/png;base64,AAAA)\n\nbelow"), "above\n\nbelow");
    }

    /// `@param` after `@param` is a list, whatever blank lines came between.
    #[test]
    fn documentation_tags_are_a_list() {
        let rendered = render("Joins.\n\n*@param* `a` — one  \n\n*@param* `b` — two\n\nMore.", Language::TypeScript, None);
        assert_eq!(rendered.text, "Joins.\n\n@param a one\n@param b two\n\nMore.");
        let comments: Vec<_> = rendered.segments.iter().filter(|s| s.comment).map(|s| (s.start_line, s.end_line, s.language)).collect();
        assert_eq!(comments, [(2, 3, Language::TypeScript), (3, 4, Language::TypeScript)]);
        // One of another language's is drawn as a tag, and no more.
        let rendered = render("_@param_ `a`", Language::PlainText, None);
        assert!(named(&rendered).contains(&("@param".to_string(), DOC_TAG)));
        assert!(rendered.emphasis.is_empty());
    }

    #[test]
    fn a_table_has_its_columns_lined_up() {
        let rendered = render("| a | `long` |\n|---|--:|\n| one | 2 |", Language::Rust, None);
        assert_eq!(rendered.text, "a   │ long\n────┼─────\none │    2");
        let rows = render(&format!("| a | b |\n|---|---|\n| {} | 2 |", "x".repeat(MAX_TABLE)), Language::Rust, None).text;
        assert!(rows.starts_with("a │ b\nxx"), "{rows}");
    }

    /// A list's words stay clear of its bullet, and so does code in it.
    #[test]
    fn a_wrapped_item_hangs_past_its_bullet() {
        let rendered = render("- one\n\n  ```rust\n  fn f() {\n      1\n  }\n  ```\n- two", Language::Rust, None);
        assert_eq!(rendered.text, "• one\n\n  fn f() {\n      1\n  }\n• two");
        assert_eq!(rendered.hangs.first(), Some(&(0, 2)));
    }

    /// A syntax this editor has no language for is still asked for by name.
    #[test]
    fn a_fence_names_its_syntax() {
        let segments = |fence: &str| render(&format!("```{fence}\nx\n```"), Language::Rust, None).segments;
        assert_eq!(segments("graphql")[0].name.as_deref(), Some("graphql"));
        assert_eq!(segments("ts {1,2}")[0].language, Language::TypeScript);
        assert_eq!(segments("ignore")[0].language, Language::Rust);
        assert_eq!(segments("text")[0].language, Language::PlainText);
    }

    #[test]
    fn plain_text_reads_as_it_was_written() {
        for text in ["__init__ <T> [a] a&lt; #1", "one\n  two\n\n- three\n1. four", "---", "a `*b*` c"] {
            assert_eq!(shown(&as_written(text)), text.replace('`', ""), "{:?}", as_written(text));
        }
    }

    #[test]
    fn a_fence_is_closed_by_one_as_long() {
        let rendered = render("````md\n```rust\nfn f()\n```\n````\nText.", Language::PlainText, None);
        assert_eq!(rendered.text, "```rust\nfn f()\n```\n\nText.");
        assert_eq!(shown("```a``` is code\nand this too"), "a is code and this too");
    }

    /// Joining lines into a paragraph counts each of them once.
    #[test]
    fn a_long_answer_is_not_cut_for_its_paragraphs() {
        let paragraph = format!("{}\n\n", "seventy characters of prose, give or take a few, on every line of it\n".repeat(20));
        let text = render(&paragraph.repeat(15), Language::PlainText, None).text;
        assert!(!text.ends_with('…'), "cut at {} characters", text.chars().count());
    }

    /// The markers leave the text, so what was between them is measured in
    /// what is left — that is what the painter draws heavier.
    #[test]
    fn emphasis_is_where_the_markers_were() {
        let rendered = render("a **bold** word and *one* more", Language::PlainText, None);
        assert_eq!(rendered.text, "a bold word and one more");
        let runs: Vec<(usize, u32, u32)> = rendered
            .emphasis
            .iter()
            .map(|e| (e.line, e.start, e.end))
            .collect();
        assert_eq!(runs, [(0, 2, 6), (0, 16, 19)]);
        for (_, start, end) in runs {
            let slice: String = rendered
                .text
                .chars()
                .skip(start as usize)
                .take((end - start) as usize)
                .collect();
            assert!(slice == "bold" || slice == "one", "{slice:?}");
        }
    }

    /// A markdown link shows its words and keeps its target: the URL leaves the
    /// text, so the words that replaced it are where it now lives. Without this
    /// a hover's "see the docs" is prose that points at nothing.
    #[test]
    fn a_link_keeps_its_target_under_the_words_that_replaced_it() {
        let rendered = render("see [the docs](https://x/y \"t\") now", Language::PlainText, None);
        assert_eq!(rendered.text, "see the docs now");
        assert_eq!(rendered.links.len(), 1);
        let link = &rendered.links[0];
        assert_eq!((link.line, link.start, link.end), (0, 4, 12));
        assert_eq!(link.url, "https://x/y");
        // A definition further down is where the words point.
        assert_eq!(render("see [this]\n\n[this]: https://x/z", Language::PlainText, None).links[0].url, "https://x/z");
        // One that is not there, and a relative target, go nowhere.
        assert!(render("[a][b] and [c](./d.md)", Language::PlainText, None)
            .links
            .is_empty());
    }

    /// A rule between two paragraphs is a line drawn across the popup: the text
    /// is left empty and the line is named, so nobody has to read three hyphens
    /// as a divider.
    #[test]
    fn a_rule_becomes_a_line_rather_than_three_hyphens() {
        let rendered = render("above\n\n---\n\nbelow", Language::PlainText, None);
        assert!(!rendered.text.contains('-'), "{:?}", rendered.text);
        let lines: Vec<&str> = rendered.text.lines().collect();
        assert_eq!(lines.first(), Some(&"above"));
        assert_eq!(lines.last(), Some(&"below"));
        // Named, and naming a line that is really there and really empty.
        assert_eq!(rendered.rules.len(), 1);
        let at = rendered.rules[0];
        assert!(lines[at].is_empty());
        assert!(at > 0 && at + 1 < lines.len());
    }

    /// What a popup shows starts and ends with text: no leading blank lines,
    /// no dangling rule, and no indent every line shares.
    #[test]
    fn the_document_is_trimmed() {
        let Rendered { text, segments, .. } = render(
            "\n\n---\n\n    fn f()\n        deeper\n\n---\n\n",
            Language::Rust,
            None,
        );
        assert_eq!(text, "fn f()\n    deeper");
        assert_eq!(segments[0].start_line, 0);
        assert_eq!(segments.last().unwrap().end_line, 2);
    }

    /// A paragraph is one line, whatever the author's terminal was. What is
    /// *not* prose keeps its own lines, and the marks inside a joined line
    /// still point at the words they were on.
    #[test]
    fn a_paragraph_is_joined_and_the_rest_is_left_alone() {
        let rendered = render(
            "the quick brown fox\njumps over the **lazy** dog\n\n- one\nstill one item\n\n# a heading\nunder it",
            Language::PlainText,
            None,
        );
        let lines: Vec<&str> = rendered.text.lines().collect();
        assert_eq!(lines[0], "the quick brown fox jumps over the lazy dog");
        assert_eq!(lines[1], "");
        // What goes on under a bullet is still the item, and what comes after a
        // heading is a paragraph of its own.
        assert_eq!(lines[2..], ["• one still one item", "", "a heading", "", "under it"]);
        // The emphasis came in on the second line and is on the first, at the
        // word it was written round.
        let strong = &rendered.emphasis[0];
        assert_eq!(strong.line, 0);
        assert_eq!(
            &lines[0][strong.start as usize..strong.end as usize],
            "lazy"
        );
    }

    /// Code is broken to the width it is given and prose is not: a signature is
    /// read by its shape and is worth the extra lines, and a paragraph is one
    /// line for the box to break where it likes.
    #[test]
    fn code_is_wrapped_tight_and_prose_is_left_long() {
        let rendered = render(
            "```rust\npub fn insert(&mut self, at: usize, text: &str) -> Result<usize, Error>\n```\n\nInserts the text at a character offset and shifts every caret after it.",
            Language::Rust,
            Some(40),
        );
        let lines: Vec<&str> = rendered.text.lines().collect();
        // Broken after a comma inside the width, and the continuation is
        // indented past the declaration it belongs to.
        assert!(lines[0].chars().count() <= 40, "{:?}", lines[0]);
        assert!(lines[1].starts_with("    "), "{:?}", lines[1]);
        assert!(
            lines.iter().take_while(|l| !l.is_empty()).count() > 1,
            "{:?}",
            rendered.text
        );
        // The prose is one line, however long it is.
        let prose = lines.last().unwrap();
        assert!(prose.chars().count() > 40, "{prose:?}");
    }

    /// A server that answers with a novel must not cost a novel to lay out.
    #[test]
    fn the_document_is_bounded() {
        let huge: String = std::iter::repeat_n("x".repeat(500), 5_000)
            .collect::<Vec<_>>()
            .join("\n");
        let text = render(&huge, Language::PlainText, None).text;
        assert!(text.lines().count() <= MAX_LINES + 1);
        // A line of the document is a paragraph now, so the bound that matters
        // is what the whole of it comes to — one line joined out of five
        // thousand would sail past a per-line cap without touching it.
        assert!(text.lines().all(|l| l.chars().count() <= 2 * MAX_PARAGRAPH));
        assert!(text.chars().count() <= MAX_CHARS + 2 * MAX_PARAGRAPH);
    }

    /// With the comment at hand, nothing is worked out: long types, defaults
    /// and types that are not there are all as it says.
    #[test]
    fn a_comment_that_was_found_is_what_the_tags_say() {
        let long = "Map<string, { one: Alpha, two: Beta }> | Set<Gamma> | Array<Delta>";
        let heads = super::super::jsdoc::heads(&format!(
            "\n * Does.\n * @param {{{long}}} a one\n * @param {{number}} [b=1]\n * @param c three\n * @returns {{R}}\n * @url x\n "
        ));
        let said = "```typescript\nf(a: X, b?: number, c: C): R\n```\nDoes.\n\n*@param* `a` — one  \n\n*@param* `b`  \n\n*@param* `c` — three  \n\n  \n\n*@url* — x";
        let shown = |said: &str, heads: &[Head]| render_beside(said, Language::JavaScript, Some(60), Some(heads)).text;
        let text = shown(said, &heads);
        let tags = text.split_once("Does.\n\n").unwrap().1;
        assert_eq!(tags, format!("@param {{{long}}} a one\n@param {{number}} [b=1]\n@param c three\n@returns {{R}}\n@url x"));
        // Only a bare `@returns`, which leaves the answer no tag at all.
        assert!(shown("```typescript\nf(): R\n```\nDoes.", &heads[3..4]).ends_with("Does.\n\n@returns {R}"));
        // Another name's comment is not used.
        assert_eq!(shown(said, &heads[1..]), render(said, Language::JavaScript, Some(60)).text);
    }

    /// The tags of a JSDoc comment are put back as they were written.
    #[test]
    fn a_tag_is_what_the_comment_says() {
        let tag = "*@type*  \n{{\n * \ta: A,\n * \tb: B,\n * }}  \n\n*@url* — x";
        let text = |markdown: &str| render(markdown, Language::JavaScript, Some(60)).text;
        assert_eq!(text(tag), "@type {{\n    a: A,\n    b: B,\n}}\n@url x");
        // One over lines is not said again under a signature that says it.
        let signed = |ty: &str| text(&format!("```typescript\nconst x: {ty}\n```\n{tag}"));
        assert_eq!(signed("{\n    a: A;\n    b: B;\n}"), "const x: {\n    a: A;\n    b: B;\n}\n\n@url x");
        assert!(signed("{\n    a: A;\n}").contains("@type"), "another type is said");
        assert!(signed("{\n    a: A;\n    b: B;\n}[]").contains("@type"));
        // What a tag says, on its line or under it; and `any` is no type.
        let of = |code: &str, tags: &str| text(&format!("```typescript\n{code}\n```\n{tags}"));
        assert_eq!(
            of("(alias) f(a: A, b?: B, c: any): R\nimport f", "*@param* `a` — one `x`  \n\n*@param* `b`  \nTwo.  \n\n*@param* `c`  \n\n*@returns* — three")
                .split_once("import f\n\n").unwrap().1,
            "@param {A} a one x\n@param {B} [b]\nTwo.\n@param c\n@returns {R} three"
        );
        // TypeScript's own comments have no types to put back.
        let typescript = render("```typescript\nf(a: A): R\n```\n*@param* `a` — one", Language::TypeScript, None).text;
        assert!(typescript.ends_with("@param a one"), "{typescript}");
        // Not a type, one that never ends, and not a tag.
        for (written, shown) in [
            ("*@see* {@link Foo}", "@see {@link Foo}"),
            ("*@type* {A", "@type {A"),
            ("plain *@x* {y}", "plain @x {y}"),
            ("```js\n*@x* y\n```", "*@x* y"),
        ] {
            assert_eq!(text(written), shown);
        }
    }

    /// Many arguments go a line each in a signature, and an example is left as
    /// somebody wrote it.
    #[test]
    fn an_example_is_not_a_signature() {
        let code = "f(a: 1, b: 2, c: 3)";
        let markdown = format!("1 of 2\n\n```ts\n{code}\n```\n\nSay:\n\n```ts\n{code}\n```");
        let shown = render(&markdown, Language::TypeScript, Some(60)).text;
        assert_eq!(shown, format!("1 of 2\n\nf(\n    a: 1,\n    b: 2,\n    c: 3\n)\n\nSay:\n\n{code}"));
    }

    /// A block of HTML is read whole: a comment or a tag may go over lines.
    #[test]
    fn a_comment_over_lines_is_not_shown() {
        let said = |markdown: &str| render(markdown, Language::Rust, None).text;
        assert_eq!(said("One\n\n<!-- not\nfor anybody\n-->\n\nTwo"), "One\n\nTwo");
        assert_eq!(said("<div>\n<img\n  src=\"a\">\nwords</div>").matches("src").count(), 0);
    }

}
