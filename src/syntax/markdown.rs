//! Just enough markdown to render what a language server says.
//!
//! Hover replies are markdown: a fenced signature, a rule, then prose. The
//! popup shows them in a real document, so this turns that markdown into
//! *text plus segments* — the fenced blocks keep the language they were tagged
//! with, everything else is markdown — and the highlight worker colours each
//! segment with its own grammar. Nothing here renders; it only decides what
//! text there is and which grammar covers which lines.
//!
//! Bounded on purpose: a document that is only ever read in a popup is capped
//! at [`MAX_LINES`] lines and [`MAX_COLS`] columns, so an enthusiastic server
//! cannot hand us a megabyte of prose to lay out.

use super::{Emphasis, Language, Link, Segment};

/// Lines a hover document may hold. Past this it is cut, with a marker.
pub const MAX_LINES: usize = 400;
/// Characters a hover line may hold, before an ellipsis takes over. A line as
/// it *arrives*: paragraphs are joined out of several of them (see `flows`), so
/// what a line of the finished document may hold is [`MAX_PARAGRAPH`].
pub const MAX_COLS: usize = 200;
/// Characters a joined paragraph may reach before the next line starts a new
/// one instead. It is one line to the reader either way — the box wraps it —
/// and this is only what stops a server's novel from becoming a single line
/// the layout has to walk end to end on every frame it is on screen.
pub const MAX_PARAGRAPH: usize = 2_000;
/// Characters the whole document may hold. `MAX_LINES` alone stopped bounding
/// it once lines began joining, since joining never adds a line.
pub const MAX_CHARS: usize = MAX_LINES * MAX_COLS;

/// What a popup shows: the text, the segments that colour it, and the runs
/// that are emphasised.
pub struct Rendered {
    pub text: String,
    pub segments: Vec<Segment>,
    /// Where the `**` used to be, in character columns of the text that is
    /// left. Sorted by line, which is what lets the painter find a row's runs
    /// by binary search.
    pub emphasis: Vec<Emphasis>,
    /// Where a `[text](url)` used to be, and what it pointed at. Same
    /// coordinates, same ordering, and for the same reason: the target left the
    /// text, so the words that are left have to carry it.
    pub links: Vec<Link>,
    /// Lines that were a `---`. They are left empty in the text and named here
    /// instead: a horizontal rule is a line drawn across the popup, not three
    /// hyphens for the reader to recognise. Sorted, like everything else here.
    pub rules: Vec<usize>,
}

/// Turn markdown into the text a popup shows, the segments that colour it and
/// the runs it draws heavier.
///
/// `default` is the language of the file the hover came from: an untagged code
/// fence in a Rust hover is Rust, which is exactly what most servers emit.
///
/// `code_width` is how wide a line of *code* may be. Prose is left as long as
/// it is — a paragraph is one line and the box it lands in decides where it
/// breaks — and code is the other way round: it is mostly types, it is read by
/// its shape, and it is worth more lines to be narrow enough to take in. The
/// language's own formatter has usually done this already (see
/// `workers::format`); this is the same width applied to the lines it did not
/// reach, and to every hover in a language nobody has a formatter for. `None`
/// leaves code exactly as it arrived.
pub fn render(markdown: &str, default: Language, code_width: Option<usize>) -> Rendered {
    let mut lines: Vec<String> = Vec::new();
    let mut segments: Vec<Segment> = Vec::new();
    let mut emphasis: Vec<Emphasis> = Vec::new();
    let mut links: Vec<Link> = Vec::new();
    let mut rules: Vec<usize> = Vec::new();
    // The language covering the run of lines being accumulated.
    let mut run: Option<(usize, Language)> = None;

    let mut close = |lines: &Vec<String>, run: &mut Option<(usize, Language)>| {
        if let Some((start, language)) = run.take()
            && lines.len() > start {
                segments.push(Segment {
                    start_line: start,
                    end_line: lines.len(),
                    language,
                                    ..Default::default()
                });
            }
    };

    let mut fence: Option<(String, Language)> = None;
    // Whether the line last put down was prose a following line may flow into.
    let mut flowing = false;
    // What has been put down, in characters: the other half of the bound, and
    // the half that survives a document of one enormous paragraph.
    let mut written = 0usize;
    for raw in markdown.lines() {
        if lines.len() >= MAX_LINES || written >= MAX_CHARS {
            lines.push("…".into());
            break;
        }
        let trimmed = raw.trim_start();
        match &fence {
            // Inside a fence: everything is code until one as long closes it.
            Some((marker, _)) => {
                let is_mark = |c: char| marker.starts_with(c);
                if trimmed.starts_with(marker.as_str()) && trimmed.trim_end().chars().all(is_mark) {
                    close(&lines, &mut run);
                    fence = None;
                    // A blank line after a block of code, always: prose that
                    // starts on the line under a signature reads as part of
                    // it. It belongs to the run that follows — the blank
                    // between two fences is prose with nothing in it — and if
                    // nothing follows, the trailing trim takes it away again.
                    run = Some((lines.len(), Language::Markdown));
                    lines.push(String::new());
                    flowing = false;
                    continue;
                }
                // Code is wrapped here and nowhere else: what the popup shows
                // *is* these lines, so the box never has to be narrow for the
                // sake of the code in it, and the prose beside it is free to
                // take the whole width.
                for piece in wrap_code(&clip(raw), code_width) {
                    if lines.len() >= MAX_LINES {
                        break;
                    }
                    written += piece.chars().count();
                    lines.push(piece);
                }
                flowing = false;
            }
            None => {
                if let Some((marker, tag)) = fence_start(trimmed) {
                    close(&lines, &mut run);
                    let language = Language::from_id(&tag).unwrap_or(default);
                    run = Some((lines.len(), language));
                    fence = Some((marker, language));
                    flowing = false;
                    continue;
                }
                // A horizontal rule is a mark, not text: the line is left empty
                // and named, and the popup draws a line across it. Three
                // hyphens for the reader to recognise as a divider is markdown
                // showing through the thing that was supposed to render it.
                if is_rule(trimmed) {
                    if run.is_none() {
                        run = Some((lines.len(), Language::Markdown));
                    }
                    rules.push(lines.len());
                    lines.push(String::new());
                    flowing = false;
                    continue;
                }
                // A blank run of any length reads as one blank line.
                // Cut before it is read, not after: what is looked for in a line
                // is looked for to the end of it, once for each `[` in it.
                let cut = raw.char_indices().nth(MAX_PARAGRAPH).map_or(raw.len(), |(at, _)| at);
                let (text, strong, targets) = inline(&raw[..cut]);
                if text.trim().is_empty() && lines.last().map(|l| l.trim().is_empty()) == Some(true)
                {
                    flowing = false;
                    continue;
                }
                if run.is_none() {
                    run = Some((lines.len(), Language::Markdown));
                }
                // A paragraph is one line.
                //
                // The newlines inside one are the author's terminal, not the
                // reader's: a doc comment is written to eighty columns, and a
                // popup that kept those breaks and then wrapped what was left
                // over is text broken twice — once at a width nobody is
                // looking at, once at the one they are — which is the ragged
                // right-hand edge of a mail written for a terminal and read on
                // a phone. Markdown says the same thing: a single newline
                // inside a paragraph is a space, and every renderer but this
                // one has always shown it that way.
                //
                // So consecutive flowing lines are joined and the box decides
                // where they break. Only *flowing* ones: a heading, a bullet,
                // a quote, a table row and an indented block are lines because
                // of what they are, and a blank line, a rule and a fence end
                // the paragraph they follow. Code is untouched — it is inside
                // a fence, which never reaches here, and the wrapping it has
                // is the wrapping its own formatter gave it.
                let this_flows = flows(raw);
                let joining = flowing
                    && this_flows
                    && !text.trim().is_empty()
                    && lines
                        .last()
                        .is_some_and(|l| !l.trim().is_empty() && l.chars().count() < MAX_PARAGRAPH);
                let (at, offset) = match joining {
                    // What the marks in this line are measured from once it
                    // has been appended: past what is already on the line and
                    // the space joining them, less the indent the continuation
                    // loses.
                    true => {
                        let last = lines.last().map(|l| l.chars().count()).unwrap_or(0);
                        let dropped = text.chars().count() - text.trim_start().chars().count();
                        (lines.len() - 1, last as isize + 1 - dropped as isize)
                    }
                    false => (lines.len(), 0),
                };
                let moved = |column: usize| (column as isize + offset).max(0) as u32;
                for (start, end) in strong {
                    emphasis.push(Emphasis {
                        line: at,
                        start: moved(start),
                        end: moved(end),
                    });
                }
                for (start, end, url) in targets {
                    links.push(Link {
                        line: at,
                        start: moved(start),
                        end: moved(end),
                        url,
                    });
                }
                let added = clip(if joining { text.trim_start() } else { &text });
                written += added.chars().count();
                match joining {
                    true => {
                        let last = lines.last_mut().expect("joining onto a line that is there");
                        last.push(' ');
                        last.push_str(&added);
                    }
                    false => lines.push(added),
                }
                flowing = this_flows;
            }
        }
    }
    close(&lines, &mut run);

    // Nothing but blank lines at either end, and nothing but a rule: a popup
    // sized around them would be mostly empty, and a horizontal rule with no
    // text above it separates nothing from nothing.
    let blank = |l: &String| l.trim().is_empty() || is_rule(l);
    while lines.last().map(&blank) == Some(true) {
        lines.pop();
    }
    let lead = lines.iter().take_while(|l| blank(l)).count();
    lines.drain(..lead);
    // An indent every remaining line shares is an indent that means nothing:
    // servers wrap docs in one, and in a popup it is just a margin the popup
    // already has. Relative indentation — the shape of the code — survives,
    // because only what *all* of them have is taken.
    let indent = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| *c == ' ').count())
        .min()
        .unwrap_or(0);
    if indent > 0 {
        for line in &mut lines {
            let cut = line.chars().take(indent).take_while(|c| *c == ' ').count();
            line.drain(..cut);
        }
    }
    let text = lines.join("\n");
    // The drain moved every line up by `lead`, emphasis included, and a run on
    // a line that is gone goes with it.
    emphasis.retain_mut(|e| {
        let kept = e.line >= lead && e.line - lead < lines.len();
        e.line = e.line.saturating_sub(lead);
        // The shared indent came off the front of every line.
        e.start = e.start.saturating_sub(indent as u32);
        e.end = e.end.saturating_sub(indent as u32);
        kept && e.end > e.start
    });
    // Same moves, same reasons.
    links.retain_mut(|l| {
        let kept = l.line >= lead && l.line - lead < lines.len();
        l.line = l.line.saturating_sub(lead);
        l.start = l.start.saturating_sub(indent as u32);
        l.end = l.end.saturating_sub(indent as u32);
        kept && l.end > l.start
    });
    rules.retain_mut(|r| {
        let kept = *r >= lead && *r - lead < lines.len();
        *r = r.saturating_sub(lead);
        kept
    });
    // The pops at either end can leave a segment reaching past what is left of
    // the document, and the drain moved every line up by `lead`.
    let count = lines.len();
    segments.retain_mut(|s| {
        s.start_line = s.start_line.saturating_sub(lead);
        s.end_line = s.end_line.saturating_sub(lead).min(count);
        s.start_line < s.end_line
    });
    Rendered {
        text,
        segments,
        emphasis,
        links,
        rules,
    }
}

/// Break one line of code so it stays inside `width` columns.
///
/// The formatter the language has is the one that knows how to do this; what
/// reaches here is what it did not — a language with no formatter installed, a
/// fragment it refused, a line it left long. So the break is the crude one that
/// is still right about code: after a space or a comma, whichever is nearest
/// the edge, and never inside a word. What comes back is the same text, on more
/// lines, which is what a type wants: it is read by its shape.
///
/// Continuations are indented past the line's own indent, so a break reads as
/// one line continued rather than as a second declaration under the first.
fn wrap_code(line: &str, width: Option<usize>) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let Some(width) = width.map(|w| w.max(16)).filter(|w| chars.len() > *w) else {
        return vec![line.to_string()];
    };
    let hang = chars.iter().take_while(|c| **c == ' ').count() + 4;
    let mut out: Vec<String> = Vec::new();
    let mut rest: &[char] = &chars;
    while !rest.is_empty() {
        let lead = if out.is_empty() { 0 } else { hang };
        // At least a few characters on a line, whatever the indent has eaten.
        let room = width.saturating_sub(lead).max(8);
        if rest.len() <= room {
            out.push(piece(lead, rest));
            break;
        }
        // The last place a break is allowed at or before the edge; the edge
        // itself when there is none, because a row wider than the box is worse
        // than a word cut in half.
        let cut = (1..=room)
            .rev()
            .find(|k| matches!(rest[k - 1], ' ' | ','))
            .unwrap_or(room);
        out.push(piece(lead, &rest[..cut]));
        rest = &rest[cut..];
        while rest.first() == Some(&' ') {
            rest = &rest[1..];
        }
    }
    out
}

/// One of those lines: the hanging indent, then the characters, with nothing
/// left dangling at the end of it.
fn piece(lead: usize, chars: &[char]) -> String {
    let mut out = " ".repeat(lead);
    out.extend(chars);
    out.truncate(out.trim_end().len());
    out
}

/// Whether this line is prose that runs on — the kind a paragraph is made of,
/// and the only kind that is joined to the line before it.
///
/// Everything with a block marker at the front is a line because of what it is:
/// a heading, a bullet or a numbered item, a quote, a table row, a definition
/// in a `<tag>`. So is anything indented four spaces, which is markdown's other
/// way of writing code. And a line ending in two spaces is markdown's own hard
/// break, which is the author saying this one ends here.
fn flows(line: &str) -> bool {
    if line.starts_with("    ") || line.starts_with('\t') || line.ends_with("  ") {
        return false;
    }
    let line = line.trim_start();
    if line.is_empty() || is_rule(line) {
        return false;
    }
    let bullet = |mark: char| {
        line.starts_with(mark)
            && line[mark.len_utf8()..].starts_with([' ', '\t'])
    };
    let numbered = {
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        digits > 0
            && line[digits..].starts_with(['.', ')'])
            && line[digits + 1..].starts_with(' ')
    };
    !(line.starts_with('#')
        || line.starts_with('>')
        || line.starts_with('|')
        || line.starts_with('<')
        || bullet('-')
        || bullet('*')
        || bullet('+')
        || numbered)
}

/// `---`, `***`, `___`: a horizontal rule, which is a separator and not text.
fn is_rule(line: &str) -> bool {
    let line = line.trim();
    line.len() >= 3
        && (line.chars().all(|c| c == '-')
            || line.chars().all(|c| c == '*')
            || line.chars().all(|c| c == '_'))
}

/// ```` ```rust ```` -> the marker to look for and the tag it carried.
fn fence_start(line: &str) -> Option<(String, String)> {
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = line.trim_start_matches(mark);
    let marker = &line[..line.len() - rest.len()];
    // Backticks further along are code between backticks, on this one line.
    if marker.len() < 3 || (mark == '`' && rest.contains('`')) {
        return None;
    }
    // A tag is one word: ```rust,ignore is still Rust.
    let tag = rest
        .trim()
        .split(|c: char| c == ',' || c.is_whitespace())
        .next()
        .unwrap_or_default();
    Some((marker.to_string(), tag.to_string()))
}

/// Where an emphasis ran within *one* line, in columns of the text the markers
/// were taken out of — what `Emphasis` is built from once the line is known.
type Run = (usize, usize);
/// The same for a link, carrying what it pointed at.
type LinkRun = (usize, usize, String);

/// Strip the inline markup that has no meaning without a renderer, keeping the
/// block markers (`#`, `-`, `>`) that the markdown grammar colours — and say
/// where the emphasis was, in columns of the text that is left, since the
/// markers that said so are no longer in it.
fn inline(line: &str) -> (String, Vec<Run>, Vec<LinkRun>) {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut strong: Vec<(usize, usize)> = Vec::new();
    let mut links: Vec<(usize, usize, String)> = Vec::new();
    // Column the innermost open emphasis started at, if any.
    let mut open: Option<usize> = None;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            // `\*` is a literal asterisk, not emphasis.
            '\\' if i + 1 < chars.len() && !chars[i + 1].is_alphanumeric() => {
                out.push(chars[i + 1]);
                i += 2;
            }
            // Code is what it says: the stars and brackets in it are its own.
            '`' => {
                let ticks = |at: usize| chars[at..].iter().take_while(|c| **c == '`').count();
                let n = ticks(i);
                i += n;
                let mut at = i;
                while at < chars.len() {
                    match ticks(at) {
                        0 => at += 1,
                        closing if closing == n => {
                            out.extend(&chars[i..at]);
                            i = at + n;
                            break;
                        }
                        other => at += other,
                    }
                }
            }
            '*' | '_' => {
                // Emphasis only when it hugs a word; `a_b` and a bullet's `*`
                // are neither.
                let doubled = chars.get(i + 1) == Some(&chars[i]);
                let hugs = chars
                    .get(i + if doubled { 2 } else { 1 })
                    .map(|c| !c.is_whitespace())
                    .unwrap_or(false)
                    || i > 0 && !chars[i - 1].is_whitespace();
                if hugs && (doubled || chars[i] == '*') {
                    // The marker leaves the text, so the run it opened is
                    // measured in what is left of it.
                    let here = out.chars().count();
                    match open.take() {
                        Some(start) if here > start => strong.push((start, here)),
                        Some(_) => {}
                        None => open = Some(here),
                    }
                    i += if doubled { 2 } else { 1 };
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            // `[text](target)` keeps its text; the target is noise in a popup.
            '[' => match link(&chars, i) {
                Some((text, target, next)) => {
                    // The words stay and the target leaves, so the words are
                    // where the target now lives: measured in the text that is
                    // left, exactly as emphasis is.
                    let at = out.chars().count();
                    out.push_str(&text);
                    let end = out.chars().count();
                    if let Some(target) = target.filter(|_| end > at) {
                        links.push((at, end, target));
                    }
                    i = next;
                }
                None => {
                    out.push('[');
                    i += 1;
                }
            },
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    (out, strong, links)
}

/// The text of a link starting at `open`, where it points, and where to carry
/// on from.
///
/// The target leaves the text — a URL in the middle of a sentence is noise to
/// read — but it is handed back rather than thrown away, because the words that
/// replace it are what the reader is going to click.
fn link(chars: &[char], open: usize) -> Option<(String, Option<String>, usize)> {
    let close = (open + 1..chars.len()).find(|&i| chars[i] == ']')?;
    let text: String = chars[open + 1..close].iter().collect();
    let mut next = close + 1;
    let mut target = None;
    // An inline `(target)`; a reference `[label]` points at a definition this
    // renderer never collected, so it has nothing to give back.
    if let Some(&opener) = chars.get(next)
        && (opener == '(' || opener == '[') {
            let closer = if opener == '(' { ')' } else { ']' };
            if let Some(end) = (next + 1..chars.len()).find(|&i| chars[i] == closer) {
                if opener == '(' {
                    // `[a](url "title")` — the title is not part of the URL.
                    let inside: String = chars[next + 1..end].iter().collect();
                    let url = inside.split_whitespace().next().unwrap_or("").to_string();
                    if url.contains("://") || url.starts_with("www.") {
                        target = Some(url);
                    }
                }
                next = end + 1;
            }
        }
    Some((text, target, next))
}

fn clip(line: &str) -> String {
    let line = line.trim_end();
    if line.chars().count() <= MAX_COLS {
        return line.to_string();
    }
    let mut out: String = line.chars().take(MAX_COLS).collect();
    out.push('…');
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
        assert_eq!(segments[1].language, Language::Markdown);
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

    #[test]
    fn inline_markup_is_stripped_and_block_markers_are_kept() {
        let text = |line: &str| inline(line).0;
        assert_eq!(text("a **bold** and `code` word"), "a bold and code word");
        assert_eq!(text("see [the docs](http://x/y) now"), "see the docs now");
        assert_eq!(text("# Heading"), "# Heading");
        assert_eq!(text("- a list *item*"), "- a list item");
        assert_eq!(text(r"a \* literal"), "a * literal");
        // An underscore inside a word is part of the word.
        assert_eq!(text("call some_function()"), "call some_function()");
    }

    /// What is between backticks is what it says, marks and brackets included.
    #[test]
    fn code_keeps_its_stars_and_brackets() {
        let text = |line: &str| inline(line).0;
        assert_eq!(text("a `*mut T` and a `*const T`"), "a *mut T and a *const T");
        assert_eq!(text("`v[0]` is **bold**, `**kwargs` is not"), "v[0] is bold, **kwargs is not");
        assert_eq!(text(r"`a\*b` and ``a`b``"), r"a\*b and a`b");
        assert_eq!(text("a stray ` and *one*"), "a stray  and one");
    }

    #[test]
    fn a_fence_is_closed_by_one_as_long() {
        let rendered = render("````md\n```rust\nfn f()\n```\n````\nText.", Language::PlainText, None);
        assert_eq!(rendered.text, "```rust\nfn f()\n```\n\nText.");
        assert_eq!(render("```a``` is code\nand this too", Language::Rust, None).text, "a is code and this too");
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
        // A reference link points at a definition nothing here collected, and a
        // relative target is not a URL: neither becomes a link that goes
        // nowhere.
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
            "the quick brown fox\njumps over the **lazy** dog\n\n- one\nstill one item\n# a heading\nunder it",
            Language::PlainText,
            None,
        );
        let lines: Vec<&str> = rendered.text.lines().collect();
        assert_eq!(lines[0], "the quick brown fox jumps over the lazy dog");
        assert_eq!(lines[1], "");
        // A bullet is a line because of what it is, and so is a heading; the
        // line after a heading is prose again and starts a paragraph of its own.
        assert_eq!(lines[2], "- one");
        assert_eq!(lines[3], "still one item");
        assert_eq!(lines[4], "# a heading");
        assert_eq!(lines[5], "under it");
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
        // Put back together it is the line the server sent.
        let code: String = lines
            .iter()
            .take_while(|l| !l.is_empty())
            .map(|l| l.trim())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            code,
            "pub fn insert(&mut self, at: usize, text: &str) -> Result<usize, Error>"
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
        assert!(text.lines().all(|l| l.chars().count() <= MAX_PARAGRAPH + MAX_COLS + 1));
        assert!(text.chars().count() <= MAX_CHARS + MAX_PARAGRAPH + MAX_COLS + 2);
    }
}
