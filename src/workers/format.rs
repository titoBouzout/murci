//! Running the code formatter a language already has, on the code a hover
//! shows.
//!
//! A server answers with the signature as it was written, which is frequently
//! one line long enough to need a window twice the screen. The formatter the
//! project already uses — rustfmt, black, prettier, gofmt — knows how to break
//! that line, so the popup asks it rather than inventing a wrapping rule of its
//! own. Nothing is installed and nothing is written: the code goes in on stdin
//! and comes back on stdout.
//!
//! Every one of these is a subprocess, so none of it may happen on the UI
//! thread: the answer comes back as an `Action` like every other worker's, and
//! the popup is built from it. The popup *waits* for this rather than opening
//! on the unformatted text and rebuilding underneath itself — a box that
//! appears and then reflows is read twice, and the second read is the one that
//! costs, since the whole document behind it is composed and coloured again.
//!
//! What a server sends is rarely a program. `(property) Foo.bar: T` is not a
//! declaration, `fn f(a: A) -> B` has no body, and a formatter handed either
//! one says no. So a fragment that will not parse is taken apart: the tag comes
//! off the front, the *type* is formatted on its own, and the parts are put
//! back together. Types are where the information is, and where the wrapping
//! is worth the most.

use std::collections::VecDeque;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::syntax::Language;

/// Fenced blocks formatted in one reply. A server that sends more than this is
/// not sending a signature any more.
const MAX_BLOCKS: usize = 8;
/// Characters in a block worth handing to a formatter.
const MAX_CODE: usize = 20_000;
/// Words a declaration opens with. With a server's tag off the front, a line
/// starting with one of these is something a formatter will take as it stands.
const DECLARES: [&str; 12] = [
    "function",
    "const",
    "let",
    "var",
    "class",
    "interface",
    "type",
    "enum",
    "namespace",
    "declare",
    "import",
    "export",
];
/// Lines a block may hold and still be read as a fragment per line. More than
/// this and it is a piece of code, whatever it failed to parse as.
const MAX_FRAGMENT_LINES: usize = 4;
/// Lines a block may hold and still be worth taking apart as *one* fragment
/// written tall. A signature returning an object literal is a handful; past
/// this it is a program, and every guess about a program is a subprocess spent
/// finding out that it was one.
const MAX_TALL_LINES: usize = 24;
/// The narrowest a second attempt may ask for. A tag long enough to take the
/// whole width is a tag, not a reason to format a signature one word per line.
const MIN_WIDTH: usize = 24;

/// Answers kept from blocks already formatted, newest last. A memo, never a
/// record of the session: past [`MEMO`] entries the oldest goes.
///
/// Signature help is what makes it worth having. It is asked again on every
/// keystroke inside the call, and the code in the answer is the same every
/// time — what moves is the argument being marked, which is prose outside the
/// fence. Without this, typing five arguments is five subprocesses that all
/// arrive at the same three lines, each of them a popup kept waiting.
static ANSWERS: Mutex<VecDeque<(Key, Option<String>)>> = Mutex::new(VecDeque::new());
/// Blocks remembered. Small on purpose: what it is for is the same question
/// asked again while the caret has not left, not a cache of the afternoon.
const MEMO: usize = 32;
/// What makes two questions the same one: the code, the grammar it is in, and
/// the width it is being broken to.
type Key = (Language, String, usize);

/// Format the fenced code in a hover reply and hand it back.
///
/// Always answers, even when nothing was installed and nothing changed: the
/// popup is waiting on this reply to open, so silence would be a hover that
/// never appears.
pub fn compose(
    actions: &Sender<Action>,
    request: u64,
    markdown: String,
    language: Language,
    width: usize,
) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let markdown = format_fences(&markdown, language, width);
        let _ = actions.send(Action::Formatted { request, markdown });
    });
}

/// Rewrite each fenced block with what its formatter makes of it, leaving
/// everything around them exactly as it was.
fn format_fences(markdown: &str, default: Language, width: usize) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<(String, Language, String)> = None;
    let mut done = 0usize;
    for raw in markdown.lines() {
        let trimmed = raw.trim_start();
        match &mut fence {
            Some((marker, language, code)) => {
                if trimmed.starts_with(marker.as_str()) {
                    let formatted = (done < MAX_BLOCKS && code.len() <= MAX_CODE)
                        .then(|| run(*language, code, width))
                        .flatten();
                    match formatted {
                        Some(text) => {
                            done += 1;
                            out.push_str(text.trim_end());
                        }
                        None => out.push_str(code.trim_end()),
                    }
                    out.push('\n');
                    out.push_str(raw);
                    out.push('\n');
                    fence = None;
                    continue;
                }
                code.push_str(raw);
                code.push('\n');
            }
            None => {
                if let Some((marker, tag)) = fence_start(trimmed) {
                    let language = Language::from_id(&tag).unwrap_or(default);
                    fence = Some((marker, language, String::new()));
                }
                out.push_str(raw);
                out.push('\n');
            }
        }
    }
    // A fence nobody closed: what was collected is still the text.
    if let Some((_, _, code)) = fence {
        out.push_str(&code);
    }
    out
}

/// ```` ```rust ```` -> the marker to look for and the tag it carried.
fn fence_start(line: &str) -> Option<(String, String)> {
    for marker in ["```", "~~~"] {
        if let Some(rest) = line.strip_prefix(marker) {
            let tag = rest
                .trim()
                .split(|c: char| c == ',' || c.is_whitespace())
                .next()
                .unwrap_or_default()
                .to_string();
            return Some((marker.to_string(), tag));
        }
    }
    None
}

/// The formatter a language is written with, told how wide the popup is.
///
/// Only formatters that read stdin and write stdout, because a formatter that
/// wants a file would mean writing one — and a hover reply is not a file. The
/// first one that is installed wins; nothing here installs anything.
fn formatters(language: Language, width: usize) -> Vec<Vec<String>> {
    let w = width.to_string();
    let argv = |parts: &[&str]| -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    };
    let prettier = |ext: &str| {
        vec![
            argv(&[
                "prettier",
                "--print-width",
                &w,
                "--stdin-filepath",
                &format!("hover.{ext}"),
            ]),
            argv(&[
                "npx",
                "--no-install",
                "prettier",
                "--print-width",
                &w,
                "--stdin-filepath",
                &format!("hover.{ext}"),
            ]),
        ]
    };
    let clang = |ext: &str| {
        vec![argv(&[
            "clang-format",
            &format!("--assume-filename=hover.{ext}"),
            &format!("--style={{BasedOnStyle: LLVM, ColumnLimit: {w}}}"),
        ])]
    };
    match language {
        Language::Rust => vec![argv(&[
            "rustfmt",
            "--emit",
            "stdout",
            "--edition",
            "2021",
            "--config",
            &format!("max_width={w}"),
        ])],
        Language::Python => vec![
            argv(&["black", "-q", "-l", &w, "-"]),
            argv(&["ruff", "format", "--line-length", &w, "-"]),
        ],
        Language::Go => vec![argv(&["gofmt"])],
        Language::Lua => vec![argv(&["stylua", "--column-width", &w, "-"])],
        Language::Bash => vec![argv(&["shfmt"])],
        Language::Toml => vec![argv(&["taplo", "format", "-"])],
        Language::JavaScript => prettier("js"),
        Language::TypeScript => prettier("ts"),
        Language::Tsx => prettier("tsx"),
        Language::Json => prettier("json"),
        Language::Css => prettier("css"),
        Language::Html => prettier("html"),
        Language::Yaml => prettier("yaml"),
        Language::Markdown => prettier("md"),
        Language::C => clang("c"),
        Language::Cpp => clang("cpp"),
        Language::Java => clang("java"),
        Language::CSharp => clang("cs"),
        _ => Vec::new(),
    }
}

/// Hand the code to the first formatter that is installed, and remember what
/// it said. `None` when none are, when it failed, or when it had nothing to
/// say — a formatter that errors on a fragment (which a hover signature often
/// is) leaves the fragment alone, and that answer is remembered too, since
/// asking again would fail again at the price of another subprocess.
fn run(language: Language, code: &str, width: usize) -> Option<String> {
    let key: Key = (language, code.to_string(), width);
    if let Ok(answers) = ANSWERS.lock()
        && let Some((_, answer)) = answers.iter().find(|(k, _)| *k == key) {
            return answer.clone();
        }
    let answer = format_block(language, code, width);
    if let Ok(mut answers) = ANSWERS.lock() {
        answers.push_back((key, answer.clone()));
        while answers.len() > MEMO {
            answers.pop_front();
        }
    }
    answer
}

/// The formatting itself, on a block nothing has been asked about yet.
fn format_block(language: Language, code: &str, width: usize) -> Option<String> {
    // Nothing in here is wider than the popup, so there is nothing to break.
    // The point of this is the wrapping, not the tidying — a server's own
    // spacing is not ours to correct — and a formatter is a subprocess the
    // popup is waiting on. Most hovers are one short line and stop here,
    // having cost nothing.
    if code.lines().all(|line| line.chars().count() <= width) {
        return None;
    }
    if let Some(text) = attempt_whole(language, code, width) {
        return Some(text);
    }
    if !splits_types(language) {
        return None;
    }
    // A server describing one thing in several sentences — `(alias) function
    // f(…): void` and the `import f` under it — is a fragment per line rather
    // than one fragment. Each is taken on its own, and only the ones too wide
    // to fit, so the short footnote under a long signature costs nothing.
    //
    // Only when none of them is indented: indentation is a shape somebody
    // already chose, and formatting a line out of it would flatten it.
    let lines: Vec<&str> = code.trim_end().lines().collect();
    if lines.len() == 1 {
        return fragment(lines[0], width);
    }
    // Several lines that are *not* a sentence each: a signature whose return
    // type is an object literal arrives already broken across lines, and the
    // break is inside one declaration rather than between two. Blank lines and
    // indentation are what say so — every line starting at column zero is a
    // list, anything else is one thing written tall. Taken whole, because
    // formatting one line of it out of its shape would flatten the rest.
    if lines.len() > MAX_FRAGMENT_LINES
        || lines
            .iter()
            .any(|l| l.trim().is_empty() || l.starts_with(char::is_whitespace))
    {
        return (lines.len() <= MAX_TALL_LINES).then(|| fragment(code.trim_end(), width))?;
    }
    let mut touched = false;
    let out: Vec<String> = lines
        .iter()
        .map(|line| {
            if line.chars().count() <= width {
                return line.to_string();
            }
            match fragment(line, width) {
                Some(text) => {
                    touched = true;
                    text
                }
                None => line.to_string(),
            }
        })
        .collect();
    touched.then(|| out.join("\n"))
}

/// The block as it stands, and the one trick that makes a whole Rust item out
/// of a Rust signature.
fn attempt_whole(language: Language, code: &str, width: usize) -> Option<String> {
    // A tag is a word in brackets a language server puts in front of what it
    // is describing — `(property)`, `(method)`, `(alias)`. It is prose, and no
    // formatter will parse a line that starts with it, so a block that opens
    // with one is not worth handing over whole: it can only fail.
    if split_tag(code).0.is_none()
        && let Some(text) = attempt(language, code, width) {
            return Some(unsemicolon(code, text));
        }
    // A hover signature is a fragment, not a program: `fn f(a: A) -> B` with
    // no body is exactly what rust-analyzer sends and exactly what rustfmt
    // refuses to parse. Giving it the empty body it is missing makes it an
    // item, and taking that body off again leaves the signature — wrapped,
    // which is the whole point.
    if language == Language::Rust && !code.contains('{') && !code.contains('}') {
        let text = attempt(language, &format!("{} {{}}", code.trim_end()), width)?;
        let text = text.trim_end();
        let text = text.strip_suffix('}')?.trim_end();
        let text = text.strip_suffix('{')?.trim_end();
        return (!text.is_empty()).then(|| text.to_string());
    }
    None
}

/// One line of what a server said, formatted by being taken apart.
///
/// Whatever is left of a declaration nobody will parse, the *type* in it still
/// parses on its own — and the type is the part worth wrapping, since that is
/// where a server puts everything it knows. So the name keeps its place and
/// the type is formatted under it.
fn fragment(code: &str, width: usize) -> Option<String> {
    // A server's footnote is prose at the *other* end, and no more parseable
    // than the tag at the front: `(+1 overload)` after a declaration is the
    // server saying there are others, not part of the declaration. It comes off
    // and goes back on, exactly as the tag does.
    let (code, note) = split_note(code);
    let put_back = |text: String| match note {
        Some(note) => format!("{text} {note}"),
        None => text,
    };
    let text = put_back(declaration(code, width)?);
    let over = longest(&text);
    if over <= width {
        return Some(text);
    }
    // The formatter was answering about a shorter line than the one that came
    // out of this. It never sees the tag, the type arguments or the qualifier
    // — they go back on afterwards — and the `function ` or `type _ =` it was
    // given to make the fragment parse comes off, so the width it was told to
    // fit into was about the wrong string. `(local function)
    // runUpdates<void>(fn: () => void, init?: boolean): void` is what that
    // costs: 57 characters of declaration, which fits, inside 71 characters of
    // line, which does not.
    //
    // So it is asked again, for a line narrower by exactly what this one
    // overran. Narrower by the *excess* rather than by everything that goes
    // back on: all of that lands on the first line, and taking it off the
    // width would break the argument list under it far harder than it needs.
    // One more subprocess, only for a line that actually overran, and only
    // once — and the answer is kept, so the next hover of the same thing pays
    // for neither.
    let narrower = width.saturating_sub(over - width).max(MIN_WIDTH);
    match declaration(code, narrower).map(put_back) {
        // Never worse than what we already had: a fragment that fits nothing
        // is a fragment the formatter has nothing more to say about.
        Some(second) if longest(&second) < over => Some(second),
        _ => Some(text),
    }
}

/// The longest line in a block, in characters — which is what "too wide for
/// the popup" means, the box being measured around the code in it.
fn longest(text: &str) -> usize {
    text.lines().map(|l| l.chars().count()).max().unwrap_or(0)
}

/// The fragment itself, with a server's prose already off both ends.
fn declaration(code: &str, width: usize) -> Option<String> {
    let (tag, rest) = split_tag(code);
    let rest = rest.trim();
    // The type arguments a call was instantiated with are not a declaration's
    // type parameters, and half of them will not parse as one. They come off
    // here and go back in front of the same bracket afterwards, which is
    // always on the first line: a formatter breaks a call inside its
    // brackets, never in the name in front of them.
    let Some((without, generics)) = split_head_generics(rest) else {
        return Some(join(tag, &body(rest, width)?));
    };
    let text = body(&without, width)?;
    let open = text.find('(')?;
    Some(join(tag, &format!("{}{generics}{}", &text[..open], &text[open..])))
}

/// `querySelectorAll<"div">(selectors: "div"): X` -> the same line without the
/// `<"div">`, and the `<"div">`.
///
/// A server prints a call with the type *arguments* it was instantiated with,
/// where a declaration carries type *parameters*. Some of them happen to read
/// as a parameter list — `<any>` and `<number>` are names, and parse — but a
/// string, a tuple or a literal type where a name has to be is a syntax error,
/// and a formatter refuses the whole line over it. So they are never sent:
/// nothing about them is being wrapped anyway.
///
/// `None` when the head does not end in one, which is most lines: a plain
/// `Array<number>.reduce(…)` has its brackets around the *receiver* and its
/// name after them, and that is a name a parser is happy with.
fn split_head_generics(code: &str) -> Option<(String, &str)> {
    let open = code.find('(')?;
    let head = &code[..open];
    if !head.ends_with('>') {
        return None;
    }
    // Backwards, because the list closes at the end and may hold lists of its
    // own: `Map<string, Array<number>>` closes twice before its own bracket.
    let mut depth = 0usize;
    let mut start = None;
    for (i, c) in head.char_indices().rev() {
        match c {
            '>' => depth += 1,
            '<' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    start = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let start = start?;
    // Nothing in front of them is not a call — `<T>(a: A): B` is a bare
    // signature, and its brackets are the only thing a name would be found by.
    (start > 0).then(|| (format!("{}{}", &head[..start], &code[open..]), &head[start..]))
}

/// The fragment with a server's type arguments already out of the way.
fn body(rest: &str, width: usize) -> Option<String> {
    // The tag was the only thing in the way: `function f(…): void` is a
    // declaration and parses on its own, it just cannot have `(alias)` in
    // front of it. Tried only when the line opens like a declaration, because
    // every guess here is a subprocess and a guess that cannot work is a
    // subprocess spent finding that out.
    if DECLARES
        .iter()
        .any(|word| rest.strip_prefix(word).is_some_and(|r| r.starts_with(' ')))
        && let Some(text) = attempt(Language::TypeScript, rest, width) {
            let text = unsemicolon(rest, text);
            return Some(text.trim_end().to_string());
        }
    if let Some((name, ty)) = split_annotation(rest) {
        let text = format_type(ty, width)?;
        return Some(format!("{name}: {}", text.trim_end()));
    }
    // Not a name and a type but a call: `Root.dispose(a: A): void`. Its own
    // name makes it a function declaration, which is a thing that parses, and
    // the qualifier in front of it goes back afterwards.
    if let Some((qualifier, signature)) = split_call(rest) {
        let text = attempt(Language::TypeScript, &format!("function {signature}"), width)?;
        let text = unsemicolon(signature, text);
        let text = text.trim_end().strip_prefix("function ")?;
        return Some(format!("{qualifier}{text}"));
    }
    // Neither: a type on its own, which is what a server answers with when
    // there is no name to give it.
    let text = format_type(rest, width)?;
    Some(text.trim_end().to_string())
}

/// Put a server's tag back in front of what was formatted without it.
fn join(tag: Option<&str>, code: &str) -> String {
    match tag {
        Some(tag) => format!("{tag} {code}"),
        None => code.to_string(),
    }
}

/// `Root.dispose(a: A): void` -> what qualifies the name, and the call from
/// the name onwards. `None` when the head is anything but a dotted path and a
/// name, with generics if it has them: an expression put back together would
/// be invented syntax, and leaving it alone is always allowed.
///
/// A word in front of the name qualifies it as much as a dotted path does:
/// `constructor Widget(a: A): Widget` is how a class's own constructor is
/// described, and no parser will take the word — while `Widget(a: A): Widget`
/// behind it is a declaration like any other. A space, not any whitespace: a
/// server writes one, and byte arithmetic on a character that is not one would
/// be a panic waiting for the hover that has it.
fn split_call(code: &str) -> Option<(&str, &str)> {
    let open = code.find('(')?;
    let head = &code[..open];
    let cut = head
        .rfind(['.', ' '])
        .map(|i| i + 1)
        .unwrap_or(0);
    let name = &head[cut..];
    let base = name.split('<').next()?;
    let generics = &name[base.len()..];
    let named = !base.is_empty()
        && base
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$');
    let generic = generics.is_empty() || (generics.starts_with('<') && generics.ends_with('>'));
    (named && generic).then_some((&code[..cut], &code[cut..]))
}

/// A type on its own is not a statement — `{ a: string }` is a block with a
/// label in it, if it parses at all — so it is formatted as the one thing that
/// will hold any type at all: an alias nobody ever sees. The alias goes on
/// before and comes off after, and what is left is the type, wrapped.
///
/// Always as TypeScript, whatever the fence said. A JavaScript hover is
/// written in types too — that is what the server has to say about it — and
/// the JavaScript parser would only refuse them.
fn format_type(ty: &str, width: usize) -> Option<String> {
    const OPEN: &str = "type _ =";
    let text = attempt(Language::TypeScript, &format!("{OPEN} {ty}"), width)?;
    let text = text.trim_end();
    let text = text.strip_suffix(';').unwrap_or(text);
    let rest = text.strip_prefix(OPEN)?;
    // The alias fitted on one line, or the formatter broke after the `=` and
    // indented what followed by its own margin. Either way what comes back is
    // the type at column zero.
    Some(match rest.strip_prefix('\n') {
        Some(body) => dedent(body),
        None => rest.trim_start().to_string(),
    })
}

/// Take off the indent every line shares. Only what *all* of them have, so the
/// shape inside survives.
fn dedent(text: &str) -> String {
    let indent = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().take_while(|c| *c == ' ').count())
        .min()
        .unwrap_or(0);
    text.lines()
        .map(|l| {
            let cut = l.chars().take(indent).take_while(|c| *c == ' ').count();
            &l[cut..]
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Formatters that will take a bare type as a whole input — which is what
/// makes formatting one worth trying at all.
fn splits_types(language: Language) -> bool {
    matches!(
        language,
        Language::TypeScript | Language::Tsx | Language::JavaScript
    )
}

/// `…: void (+1 overload)` -> the declaration, and the note a server put after
/// it. `None` for anything else that happens to end in a bracket: only a group
/// opened by `(+` and closed at the very end, with no brackets of its own
/// inside, is one of these.
fn split_note(code: &str) -> (&str, Option<&str>) {
    let trimmed = code.trim_end();
    let Some(open) = trimmed.rfind("(+") else {
        return (code, None);
    };
    let note = &trimmed[open..];
    if !note.ends_with(')') || note[1..note.len() - 1].contains(['(', ')']) {
        return (code, None);
    }
    let before = trimmed[..open].trim_end();
    if before.is_empty() {
        return (code, None);
    }
    (before, Some(note))
}

/// `(property) Foo.bar: T` -> the tag and what follows it.
fn split_tag(code: &str) -> (Option<&str>, &str) {
    let trimmed = code.trim_start();
    if !trimmed.starts_with('(') {
        return (None, code);
    }
    match trimmed.find(')') {
        // A tag is a word or two, never an expression: `(a + b) * c` opens
        // with a bracket too, and is not one.
        Some(end) if trimmed[1..end].chars().all(|c| c.is_alphabetic() || c == ' ') => {
            (Some(&trimmed[..=end]), &trimmed[end + 1..])
        }
        _ => (None, code),
    }
}

/// `Foo.bar: Record<string, X>` -> the name and the type, split at the colon
/// that separates them: the first one that is not inside brackets of any kind,
/// because a type is full of colons that are not this one.
fn split_annotation(code: &str) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (i, c) in code.char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ':' if depth == 0 => {
                let (name, ty) = (code[..i].trim_end(), code[i + 1..].trim_start());
                // A name with a bracket in it is a call signature, not a name,
                // and putting it back together would be inventing syntax.
                return (!name.is_empty() && !ty.is_empty() && !name.contains('('))
                    .then_some((name, ty));
            }
            _ => {}
        }
    }
    None
}

/// A formatter given a fragment answers with a statement, and a statement ends
/// in a semicolon nobody asked for. Only one we added comes off.
fn unsemicolon(before: &str, after: String) -> String {
    if before.trim_end().ends_with(';') {
        return after;
    }
    match after.trim_end().strip_suffix(';') {
        Some(text) => text.to_string(),
        None => after,
    }
}

/// One pass through whichever of a language's formatters is installed.
///
/// The list is what to *find*, not what to try: a formatter that started and
/// said no has answered — the fragment is not one it will parse, and the next
/// name on the list is the same program reached another way, which will refuse
/// it in the same words a second later. Only a program that is not there is
/// worth moving past, and `npx` behind `prettier` is exactly that case. Every
/// one of these is a subprocess the popup is waiting on, and half of what is
/// handed over here is expected to be refused.
fn attempt(language: Language, code: &str, width: usize) -> Option<String> {
    for argv in formatters(language, width) {
        let (program, args) = argv.split_first()?;
        // Not installed: the next way of reaching it, if there is one.
        let Some(program) = on_path(program) else { continue };
        let text = pipe(&program, args, std::path::Path::new("."), code, HOVER_BUDGET_MS).ok()?;
        return (!text.trim().is_empty()).then_some(text);
    }
    None
}

// ---------------------------------------------------------------------------
// Laying out a whole document, with the formatter the project itself uses.
//
// The other half of this file. Above is the hover formatter, which wraps a
// signature a server sent; this is the one that rewrites the file the user is
// editing, and the difference in what it may cost is the whole of why it is
// written differently.
//
// Three rules it keeps that the hover path does not have to:
//
// * **stdin and stdout are drained at the same time.** `attempt` writes the
//   whole of its input and only then reads the output, which is fine for a
//   signature and deadlocks on a document: past a pipe buffer the child stops
//   reading stdin until somebody reads its stdout, and nobody is. A thread
//   each, and this one waits.
// * **There is a budget.** A formatter that will not finish is killed and the
//   file is written exactly as it is on the screen. A save is never lost to
//   one.
// * **The line ending is the document's.** Formatters emit `\n`; the rope
//   holds whatever the file had, and `SetLineEnding` is a command the user
//   has. Re-encoding before the diff is what stops a CRLF file coming back as
//   one edit per line and being silently converted.
//
// And what comes back is not text but *edits*: the diff is here, on this
// thread, so the UI thread never walks the document. Carets ride those edits
// like any other (`follow_edits`), which is what makes formatting keep the
// place the user was typing in rather than putting the caret back where its
// offset used to be.

/// One replacement, in character offsets into the text the worker was given.
/// The version the reply carries is what says those offsets still mean
/// something.
#[derive(Clone, Debug, PartialEq)]
pub struct Splice {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// What laying a document out came to.
#[derive(Clone, Debug)]
pub enum Laid {
    /// It ran, and this is what to change.
    Edits(Vec<Splice>),
    /// It ran and had nothing to change.
    Unchanged,
    /// Nothing here answers for this file: no entry's `when` held, or the ones
    /// that matched are not installed. `Some` names the last one tried, which
    /// is worth saying once; `None` is "this project is not kept with any of
    /// them", which is not news.
    Declined(Option<String>),
    /// One ran and said no. What it said on stderr, first line.
    Failed(String),
}

/// Everything the worker needs, owned. A worker never reads state.
pub struct Job {
    /// The file, absolute and canonical — what the formatter is told it is
    /// laying out, and the folder it is run in. Both, because tools split on
    /// which one they read their configuration relative to, and a project's
    /// own config is the point of all of this.
    pub path: std::path::PathBuf,
    /// The document as it stands. A rope, so this costs nothing to hand over.
    pub text: ropey::Rope,
    /// What the document's lines end with, which the answer is brought back to.
    pub ending: &'static str,
    /// Whether this document is indented with tabs, and how wide one is: the
    /// two substitutions, for the formatters that have nowhere else to read
    /// them from.
    pub tabs: bool,
    pub tab_width: usize,
    pub timeout_ms: u64,
    /// The entries that match this file by extension or syntax, best first.
    /// Which of them actually answers is decided here, because deciding it
    /// means asking the filesystem.
    pub formatters: Vec<crate::user::format::Formatter>,
}

/// Lay a document out on a thread of its own, and send the answer back.
///
/// A thread per job rather than a worker with a queue: there is at most one of
/// these in flight per document (`AppState` refuses a second), a job is one
/// subprocess and then it is over, and a queue would be a backlog of formats
/// of text that has since moved on — which is the thing "coalesce, don't
/// queue" exists to stop.
pub fn lay_out(actions: &Sender<Action>, request: u64, job: Job) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let laid = perform(&job);
        let _ = actions.send(Action::LaidOut { request, laid });
    });
}

fn perform(job: &Job) -> Laid {
    let dir = job.path.parent().unwrap_or(std::path::Path::new("."));
    // The first entry whose condition holds *and* whose program is there. A
    // configured formatter that is not installed is not a reason to stop
    // looking: `biome.json` and a `.prettierrc` in one project is exactly the
    // case, and so is a machine where only one of the two is installed.
    let mut missing: Option<String> = None;
    for formatter in &job.formatters {
        if formatter.command.is_empty() || !answers_here(formatter, dir) {
            continue;
        }
        // The last question, and the only one that costs anything: the tool's
        // own answer to whether this project has already said how it wants to
        // be laid out. Asked here, after everything free has agreed the entry
        // applies, so nothing pays for it that was not about to run anyway.
        if stands_aside(formatter, job, dir) {
            continue;
        }
        let words: Vec<String> = formatter.command.iter().map(|w| expand(w, job)).collect();
        let (program, args) = words.split_first().expect("checked not empty");
        let Some(program) = resolve(program, dir) else {
            missing = Some(formatter.name.clone());
            continue;
        };
        let before = job.text.to_string();
        return match pipe(&program, args, dir, &before, job.timeout_ms) {
            Err(why) => Laid::Failed(format!("{}: {why}", formatter.name)),
            Ok(after) => {
                // A formatter that says nothing at all has not laid the file
                // out, it has lost it. Never an edit that empties the buffer.
                if after.trim().is_empty() && !before.trim().is_empty() {
                    return Laid::Failed(format!("{} said nothing", formatter.name));
                }
                let after = reencode(&after, job.ending);
                match splices(&before, &after) {
                    edits if edits.is_empty() => Laid::Unchanged,
                    edits => Laid::Edits(edits),
                }
            }
        };
    }
    Laid::Declined(missing)
}

/// Whether this entry answers for a file in this folder: its `when` is
/// satisfied and its `unless` is not in the way. An empty list on either side
/// says nothing, which is most entries.
fn answers_here(formatter: &crate::user::format::Formatter, dir: &std::path::Path) -> bool {
    let when = formatter.when.is_empty() || found(&formatter.when, dir);
    let unless = formatter.unless.is_empty() || !found(&formatter.unless, dir);
    when && unless
}

/// Whether the tool itself says this entry should keep out of the way.
///
/// The argv in `unless_run` is run with the same substitutions and the same
/// budget as the formatter, and its *exit status* is the answer: zero means
/// yes, there is something here that has already said what it wants. Nothing
/// is read from it — `prettier --find-config-path` prints the path it found,
/// which is worth nothing to us beyond the fact that it found one.
///
/// A program that is not there cannot answer, and an entry is never stood
/// aside from on a question nobody could ask: it would fail to run a moment
/// later for the same reason, and the entry behind it gets its turn either
/// way.
fn stands_aside(
    formatter: &crate::user::format::Formatter,
    job: &Job,
    dir: &std::path::Path,
) -> bool {
    if formatter.unless_run.is_empty() {
        return false;
    }
    let words: Vec<String> = formatter.unless_run.iter().map(|w| expand(w, job)).collect();
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let Some(program) = resolve(program, dir) else {
        return false;
    };
    pipe(&program, args, dir, "", job.timeout_ms).is_ok()
}

/// Whether one of these names exists in this folder or above it.
///
/// Bounded by how deep the file is, walked once per format, and never a
/// listing — each step asks about the handful of names by name. An empty list
/// finds nothing, which is why the two questions above it spell out what empty
/// means for each rather than leaving it to this.
fn found(names: &[String], from: &std::path::Path) -> bool {
    let mut dir = Some(from);
    while let Some(here) = dir {
        if names.iter().any(|name| here.join(name).exists()) {
            return true;
        }
        dir = here.parent();
    }
    false
}

/// Where the program actually is: the project's own copy first.
///
/// `node_modules/.bin/prettier` is the version the project pins and the one
/// its CI runs, so a global install shadowing it would lay the file out one
/// way here and another way in the build. The same walk `holds` does, and only
/// for a bare name — a command written with a path in it is that path.
fn resolve(program: &str, from: &std::path::Path) -> Option<std::path::PathBuf> {
    // A tool installed under the user's own home is written the way they would
    // write it in a shell, and nothing else here would expand that — this is
    // an argv, not a command line, and there is no shell to do it.
    if let Some(rest) = program.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        let path = std::path::PathBuf::from(home).join(rest);
        return path.is_file().then_some(path);
    }
    if program.contains('/') || program.contains('\\') {
        let path = std::path::PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    let mut dir = Some(from);
    while let Some(here) = dir {
        let path = here.join("node_modules").join(".bin").join(program);
        if path.is_file() {
            return Some(path);
        }
        dir = here.parent();
    }
    on_path(program)
}

/// Where `PATH` has an executable of this name — `which` without the
/// subprocess.
///
/// Looked up here rather than left to the spawn for two reasons. "Not
/// installed" has to be told apart from "ran and failed", because the first
/// tries the next entry and the second is an answer. And what comes back is
/// the *path*, not the name: the child is spawned with a working directory of
/// its own, and a bare name is one `PATH` entry of `.` away from meaning
/// something else there.
fn on_path(program: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        // Windows names the same file with an extension on it. Appended
        // rather than set, because a program may have a dot in its own name.
        for suffix in [".exe", ".cmd", ".bat"] {
            let candidate = dir.join(format!("{program}{suffix}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// The substitutions, anywhere inside a word — so `--assume-filename={file}`
/// is one argument and not two.
fn expand(word: &str, job: &Job) -> String {
    if !word.contains('{') {
        return word.to_string();
    }
    let dir = job.path.parent().unwrap_or(std::path::Path::new("."));
    word.replace("{file}", &job.path.to_string_lossy())
        .replace("{dir}", &dir.to_string_lossy())
        .replace("{tabs}", if job.tabs { "true" } else { "false" })
        .replace("{tab_width}", &job.tab_width.to_string())
}

/// Run it: the text in on stdin, the text out on stdout, a budget over both.
///
/// A thread for each pipe, because a child that is writing a megabyte to
/// stdout stops reading stdin until somebody drains it — write-then-read
/// deadlocks on any document big enough to fill a pipe buffer, which is
/// around sixty kilobytes. This thread does neither and only waits, which is
/// also what lets the budget be a budget: it is the one that can still notice
/// the clock and kill the child.
fn pipe(
    program: &std::path::Path,
    args: &[String],
    cwd: &std::path::Path,
    input: &str,
    budget_ms: u64,
) -> Result<String, String> {
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        let text = input.to_string();
        std::thread::spawn(move || {
            // A formatter that refuses the input closes its stdin and exits;
            // the broken pipe that causes is its answer, not an error of ours.
            let _ = stdin.write_all(text.as_bytes());
        });
    }
    let drained = |stream: Option<Box<dyn std::io::Read + Send>>| {
        let (tx, rx) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut out);
            }
            let _ = tx.send(out);
        });
        rx
    };
    let reader = drained(child.stdout.take().map(|s| Box::new(s) as _));
    let complaint = drained(child.stderr.take().map(|s| Box::new(s) as _));

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(budget_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Err(err) => return Err(err.to_string()),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("gave up after {budget_ms}ms"));
                }
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
        }
    };

    // Under the same budget: a program it left running in the background may
    // hold these open for as long as it lives. What had arrived by then may be
    // half of the answer, so it is not one.
    let out = reader.recv_deadline(deadline);
    let err = complaint.recv_deadline(deadline).unwrap_or_default();
    if !status.success() {
        let said = String::from_utf8_lossy(&err);
        let first = said.lines().find(|line| !line.trim().is_empty()).unwrap_or("");
        return Err(match first.is_empty() {
            true => format!("exit {}", status.code().unwrap_or(-1)),
            false => first.trim().to_string(),
        });
    }
    // Not lossy: a formatter that hands back bytes that are not text has not
    // laid the file out, and writing the replacement characters into the
    // user's file would be the worst possible way to say so.
    let out = out.map_err(|_| format!("something it started still held its output after {budget_ms}ms"))?;
    String::from_utf8(out).map_err(|_| "answered with something that is not text".to_string())
}

/// Bring what the formatter said back to the document's own line ending.
///
/// Formatters emit `\n`. The rope holds what the file had, and which one that
/// is is an answer the user can change (`SetLineEnding`). Without this a CRLF
/// document diffs as every line changed, the formatter converts the file
/// nobody asked it to, and the diff in the project is unreadable.
fn reencode(text: &str, ending: &str) -> String {
    if ending == "\n" {
        return match text.contains('\r') {
            false => text.to_string(),
            true => text.replace("\r\n", "\n").replace('\r', "\n"),
        };
    }
    let flat = text.replace("\r\n", "\n").replace('\r', "\n");
    flat.replace('\n', ending)
}

/// How long a formatter may take over a popup's code, which is a signature the
/// user is waiting to read.
const HOVER_BUDGET_MS: u64 = 3_000;

/// How far a line diff may go before it is not worth the walk.
///
/// `D` is the number of lines that differ; the work is `O((n + m) * D)`. A
/// file being laid out for the first time changes nearly every line, and a
/// diff of it is a whole-file replacement however carefully it is computed —
/// so past this the answer is one edit and the walk stops. Two thousand is a
/// long way past any reformatting of a file that was already formatted, which
/// is the case worth being precise about.
const MAX_DIVERGENCE: usize = 2_000;

/// The changed runs, as replacements in character offsets into `before`.
///
/// Lines, not characters: a formatter moves lines about, and a character diff
/// of two thousand lines would find its own imaginative way to say so. The
/// common start and end come off first — which is most of a file, most of the
/// time — and what is left goes through Myers.
///
/// Then each replacement has its own common start and end taken off, in
/// characters. That is what makes a line whose indentation changed into an
/// edit of the indentation, so a caret in the middle of it keeps its column
/// instead of being pushed to wherever the line was rewritten from.
pub fn splices(before: &str, after: &str) -> Vec<Splice> {
    if before == after {
        return Vec::new();
    }
    let old: Vec<&str> = before.split_inclusive('\n').collect();
    let new: Vec<&str> = after.split_inclusive('\n').collect();

    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let at = |lines: &[&str], upto: usize| -> usize {
        lines[..upto].iter().map(|line| line.chars().count()).sum()
    };
    let start = at(&old, head);
    let old_mid = &old[head..old.len() - tail];
    let new_mid = &new[head..new.len() - tail];

    let ops = match myers(old_mid, new_mid, MAX_DIVERGENCE) {
        Some(ops) => ops,
        // Too far apart to be worth describing in pieces: one replacement of
        // everything between the parts that did match.
        None => vec![Op::Del(old_mid.len()), Op::Ins(new_mid.len())],
    };

    let mut out: Vec<Splice> = Vec::new();
    let (mut a, mut b, mut offset) = (0usize, 0usize, start);
    let mut index = 0;
    while index < ops.len() {
        match ops[index] {
            Op::Eq(n) => {
                offset += at(&old_mid[a..a + n], n);
                a += n;
                b += n;
                index += 1;
            }
            // A delete and the insert that follows it are one replacement, so
            // that the common characters between them can come off.
            Op::Del(n) => {
                let inserted = match ops.get(index + 1) {
                    Some(Op::Ins(m)) => *m,
                    _ => 0,
                };
                let removed: String = old_mid[a..a + n].concat();
                let text: String = new_mid[b..b + inserted].concat();
                out.push(trimmed(offset, removed, text));
                offset += at(&old_mid[a..a + n], n);
                a += n;
                b += inserted;
                index += 1 + usize::from(inserted > 0);
            }
            Op::Ins(m) => {
                let text: String = new_mid[b..b + m].concat();
                out.push(Splice { start: offset, end: offset, text });
                b += m;
                index += 1;
            }
        }
    }
    out.retain(|splice| splice.start != splice.end || !splice.text.is_empty());
    out
}

/// One replacement with the characters both sides agree on taken off each end.
fn trimmed(start: usize, removed: String, text: String) -> Splice {
    let head = removed
        .chars()
        .zip(text.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let tail = removed
        .chars()
        .rev()
        .zip(text.chars().rev())
        .take_while(|(a, b)| a == b)
        .count()
        .min(removed.chars().count() - head)
        .min(text.chars().count() - head);
    let cut = |s: &str, from: usize, upto: usize| -> String {
        s.chars().skip(from).take(upto.saturating_sub(from)).collect()
    };
    let removed_len = removed.chars().count();
    let text_len = text.chars().count();
    Splice {
        start: start + head,
        end: start + removed_len - tail,
        text: cut(&text, head, text_len - tail),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Eq(usize),
    Del(usize),
    Ins(usize),
}

/// Myers' greedy diff, with a ceiling.
///
/// The textbook algorithm, with the one change that the diagonals are kept
/// inside the rectangle rather than left to run off it: `k` is clamped to
/// `[-m, n]`, and the two moves out of a clamped edge are forced instead of
/// compared, because the neighbour a comparison would read is a diagonal no
/// path can be on. Without that a document whose formatted version is much
/// shorter than the original walks off the end of `b` and reports a distance
/// it did not find.
///
/// `None` when the two are further apart than `max_d` lines.
fn myers(a: &[&str], b: &[&str], max_d: usize) -> Option<Vec<Op>> {
    let (n, m) = (a.len(), b.len());
    if n == 0 && m == 0 {
        return Some(Vec::new());
    }
    let offset = (n + m) as isize;
    let mut v = vec![0usize; 2 * (n + m) + 1];
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let cap = max_d.min(n + m);
    for d in 0..=cap {
        trace.push(v.clone());
        let (lo, hi) = band(d, n, m);
        let mut k = lo;
        while k <= hi {
            // Nothing has been moved yet at the origin, so there is no
            // predecessor to have come from.
            let mut x = match d {
                0 => 0,
                _ => step(&v, k, d, n, m, offset).1,
            };
            let mut y = (x as isize - k) as usize;
            while x < n && y < m && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            v[(k + offset) as usize] = x;
            if x >= n && y >= m {
                return Some(backtrack(&trace, n, m, offset, d));
            }
            k += 2;
        }
    }
    None
}

/// The diagonals a path can be on after `d` moves: within `d` of the origin,
/// inside the rectangle, and on `d`'s own parity.
///
/// Both ends are brought back onto the parity — `lo` up and `hi` down — so
/// that the band is exactly the set of diagonals row `d` of the table holds.
/// [`step`] tests membership of it, which is what tells a forced move from a
/// chosen one, so a band that named a diagonal no path is on would read the
/// table where nothing was written.
fn band(d: usize, n: usize, m: usize) -> (isize, isize) {
    let d = d as isize;
    let mut lo = (-d).max(-(m as isize));
    let mut hi = d.min(n as isize);
    if (d - lo).rem_euclid(2) != 0 {
        lo += 1;
    }
    if (d - hi).rem_euclid(2) != 0 {
        hi -= 1;
    }
    (lo, hi)
}

/// Which diagonal the point on diagonal `k` after `d` moves came from, and the
/// `x` that move lands on.
///
/// One function so that walking forward and walking back cannot disagree about
/// which neighbour was chosen — they read the same row of the same table and
/// have to make the same choice from it.
///
/// The two numbers are not the same thing, and the difference is the whole of
/// the backtrack: the `x` here is where the move *ends*, while the
/// predecessor's own `x` is `v[prev_k]`. Walking back wants the second and
/// looks it up rather than taking this one.
///
/// Down is an insertion — `y` grows, `x` does not — and right is a deletion.
/// Which of them it was is a comparison only where both were available: at the
/// edges of the previous row one of the two diagonals does not exist, and
/// reading it would be reading a cell nothing wrote.
fn step(v: &[usize], k: isize, d: usize, n: usize, m: usize, offset: isize) -> (isize, usize) {
    let ki = (k + offset) as usize;
    let (lo, hi) = band(d - 1, n, m);
    let down = match (k < hi, k > lo) {
        (true, false) => true,
        (false, true) => false,
        // Both, or — at the very first move away from a degenerate rectangle —
        // neither, in which case the one that stays inside it is the answer
        // and the comparison picks it.
        _ => v[ki - 1] < v[ki + 1],
    };
    match down {
        true => (k + 1, v[ki + 1]),
        false => (k - 1, v[ki - 1] + 1),
    }
}

/// Walk the recorded rows back from the corner, turning each move into an op.
fn backtrack(trace: &[Vec<usize>], n: usize, m: usize, offset: isize, end: usize) -> Vec<Op> {
    let mut ops: Vec<Op> = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (0..=end).rev() {
        let v = &trace[d];
        let k = x as isize - y as isize;
        // The predecessor's own corner, not where the move off it landed. At
        // the origin there is no predecessor and no move — only the run of
        // lines both texts start with.
        let (prev_x, prev_y) = match d {
            0 => (0, 0),
            _ => {
                let (prev_k, _) = step(v, k, d, n, m, offset);
                let prev_x = v[(prev_k + offset) as usize];
                (prev_x, (prev_x as isize - prev_k).max(0) as usize)
            }
        };
        // Undo the diagonal run first: it is the lines both texts have, and it
        // ends exactly where the one move that got here started.
        while x > prev_x && y > prev_y {
            push(&mut ops, Op::Eq(1));
            x -= 1;
            y -= 1;
        }
        if d == 0 {
            break;
        }
        // What is left is that one move: `x` unmoved means it came down, which
        // is a line the new text has and the old one does not.
        match x == prev_x {
            true => {
                push(&mut ops, Op::Ins(1));
                y -= 1;
            }
            false => {
                push(&mut ops, Op::Del(1));
                x -= 1;
            }
        }
    }
    ops.reverse();
    // Built backwards, so a delete and the insert that replaces it may have
    // come out the other way round. They are at the same place either way —
    // there is nothing between them — and `splices` reads a delete followed by
    // an insert as one replacement, which is what lets the characters they
    // have in common come off.
    let mut index = 0;
    while index + 1 < ops.len() {
        if let (Op::Ins(inserted), Op::Del(removed)) = (ops[index], ops[index + 1]) {
            ops[index] = Op::Del(removed);
            ops[index + 1] = Op::Ins(inserted);
        }
        index += 1;
    }
    ops
}

/// Add one move to the run being built, rather than one op per line.
fn push(ops: &mut Vec<Op>, op: Op) {
    match (ops.last_mut(), op) {
        (Some(Op::Eq(n)), Op::Eq(_)) => *n += 1,
        (Some(Op::Del(n)), Op::Del(_)) => *n += 1,
        (Some(Op::Ins(n)), Op::Ins(_)) => *n += 1,
        _ => ops.push(op),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program left running behind the formatter holds its output open. The
    /// budget is over that as well.
    #[cfg(unix)]
    #[test]
    fn the_budget_covers_what_a_formatter_leaves_behind() {
        let began = std::time::Instant::now();
        let sh = on_path("sh").unwrap();
        let args = ["-c".to_string(), "cat; sleep 20 &".to_string()];
        assert!(pipe(&sh, &args, std::path::Path::new("/"), "x", 300).is_err());
        assert!(began.elapsed() < std::time::Duration::from_secs(10));
        let args = ["-c".to_string(), "cat".to_string()];
        assert_eq!(pipe(&sh, &args, std::path::Path::new("/"), "x", 10_000).as_deref(), Ok("x"));
    }

    /// Everything outside a fence is left exactly as it was, whether or not a
    /// formatter for the fence exists on this machine.
    #[test]
    fn prose_is_never_touched() {
        let source = "Some **prose**.\n\n```nonsense\nas written\n```\n\nMore prose.\n";
        assert_eq!(format_fences(source, Language::PlainText, 80), source);
    }

    /// A server's tag is prose in front of a declaration: it comes off, the
    /// type behind it is formatted on its own, and both go back.
    #[test]
    fn a_tagged_declaration_is_taken_apart() {
        assert_eq!(
            split_tag("(property) Foo.bar: string"),
            (Some("(property)"), " Foo.bar: string")
        );
        assert_eq!(split_tag("const x: number"), (None, "const x: number"));
        // Not every bracket is a tag.
        assert_eq!(split_tag("(a + b) * c"), (None, "(a + b) * c"));
    }

    /// The colon that separates a name from its type is the first one outside
    /// brackets — a type is full of the other kind.
    #[test]
    fn the_type_is_split_off_at_the_right_colon() {
        assert_eq!(
            split_annotation("Foo.bar: Record<string, { a: number }>"),
            Some(("Foo.bar", "Record<string, { a: number }>"))
        );
        // A call signature is not a name with a type after it.
        assert_eq!(split_annotation("dispose(this: Root): void"), None);
        assert_eq!(split_annotation("Record<string, number>"), None);
    }

    /// A formatter answers with a statement; the semicolon it ends in is the
    /// formatter's, not the server's, unless the server sent one.
    #[test]
    fn a_semicolon_nobody_sent_comes_off() {
        assert_eq!(unsemicolon("const x: T", "const x: T;\n".into()), "const x: T");
        assert_eq!(unsemicolon("const x: T;", "const x: T;\n".into()), "const x: T;\n");
    }

    /// The whole path, against the real formatter, on the shapes a TypeScript
    /// server actually sends. Skipped where prettier is not installed, which
    /// is the same thing the editor does.
    #[test]
    fn real_typescript_fragments_come_back_wrapped() {
        if attempt(Language::TypeScript, "const x: number", 60).is_none() {
            eprintln!("no prettier; skipped");
            return;
        }
        // A declaration prettier already accepts: wrapped, and without the
        // semicolon it adds.
        let long = "function foo(a: string, b: number, c: SomeVeryLongTypeName): Promise<Record<string, Array<number>>>";
        let out = run(Language::TypeScript, long, 60).unwrap();
        assert!(out.lines().count() > 1, "{out}");
        assert!(!out.trim_end().ends_with(';'), "{out}");
        assert!(out.lines().all(|l| l.chars().count() <= 62), "{out}");
        // One it does not: the tag comes off, the type is formatted alone, and
        // the name keeps its place in front of it.
        let tagged = "(property) Owner.context: { [key: string]: any; owner: Computation | undefined }";
        let out = run(Language::TypeScript, tagged, 60).unwrap();
        assert!(out.starts_with("(property) Owner.context: {"), "{out}");
        assert!(out.contains("owner: Computation | undefined;"), "{out}");
        assert!(out.lines().count() > 1, "{out}");
        // A method is a call, not a name with a type after it: its own name
        // makes it a declaration, and the qualifier goes back on afterwards.
        let method = "(method) Root.dispose(this: Root, includeSelf: boolean, andEverythingUnderIt: boolean): void";
        let out = run(Language::TypeScript, method, 60).unwrap();
        assert!(out.starts_with("(method) Root.dispose("), "{out}");
        assert!(out.ends_with("): void"), "{out}");
        assert!(out.lines().count() > 1, "{out}");
        // An alias is two sentences: the signature, and the import under it.
        // The long one is wrapped and the short one is left alone — which is
        // also a formatter not run, since it had nothing to do.
        let alias = "(alias) function walkParents(node: Node, key: string, fn: (n: Node) => boolean): void\nimport walkParents";
        let out = run(Language::TypeScript, alias, 60).unwrap();
        assert!(out.starts_with("(alias) function walkParents("), "{out}");
        assert!(out.ends_with("\nimport walkParents"), "{out}");
        // A type with no name in front of it is still a type.
        let bare = "SomeVeryLongTypeName<WithGenerics, AndMore, AndEvenMoreHere>";
        let out = run(Language::TypeScript, bare, 40).unwrap();
        assert!(out.starts_with("SomeVeryLongTypeName<"), "{out}");
        assert!(out.lines().count() > 1, "{out}");
        // Nothing too wide to fit is nothing to do, and nothing to run.
        assert_eq!(run(Language::TypeScript, "const x: number", 60), None);
    }

    /// A server's footnote is prose, like its tag: off before the formatter
    /// sees it, back on afterwards, and never mistaken for a bracket that is
    /// part of the code.
    #[test]
    fn a_servers_footnote_comes_off_the_end() {
        assert_eq!(
            split_note("(method) Foo.bar(): void (+1 overload)"),
            ("(method) Foo.bar(): void", Some("(+1 overload)"))
        );
        assert_eq!(
            split_note("(method) Foo.bar(): void (+12 overloads)"),
            ("(method) Foo.bar(): void", Some("(+12 overloads)"))
        );
        // A call is not a footnote, and neither is a bracket in the middle.
        let plain = "function f(a: A): void";
        assert_eq!(split_note(plain), (plain, None));
        let inner = "const x: (a: (b: B)) => C";
        assert_eq!(split_note(inner), (inner, None));
    }

    /// The shape that used to come back untouched: one declaration a server
    /// already broke across lines, with a footnote after it. It is one
    /// fragment, not three, and the note is not code.
    #[test]
    fn a_signature_written_tall_is_one_fragment() {
        if attempt(Language::TypeScript, "const x: number", 60).is_none() {
            eprintln!("no prettier; skipped");
            return;
        }
        let code = "(method) ObjectConstructor.fromEntries<T = any>(entries: Iterable<readonly [PropertyKey, T]>): {\n    [k: string]: T;\n} (+1 overload)";
        let out = run(Language::TypeScript, code, 60).unwrap();
        assert!(out.starts_with("(method) ObjectConstructor.fromEntries<T = any>("), "{out}");
        assert!(out.trim_end().ends_with("} (+1 overload)"), "{out}");
        // The one line that was too wide is wrapped, and nothing is left over
        // the width the popup asked for.
        assert!(out.lines().count() > 3, "{out}");
        assert!(out.lines().all(|l| l.chars().count() <= 62), "{out}");
    }

    /// The type arguments a server prints where a declaration carries type
    /// parameters. They come off the name before the formatter sees the line,
    /// because half of them are not names and it would refuse the whole line
    /// over them.
    #[test]
    fn instantiated_type_arguments_come_off_the_name() {
        assert_eq!(
            split_head_generics(r#"ParentNode.querySelectorAll<"div">(selectors: "div"): X"#),
            Some((
                r#"ParentNode.querySelectorAll(selectors: "div"): X"#.to_string(),
                r#"<"div">"#
            ))
        );
        // Nested, and closing twice before the bracket that ends the head.
        assert_eq!(
            split_head_generics("f<Map<string, number>>(a: A): B"),
            Some(("f(a: A): B".to_string(), "<Map<string, number>>"))
        );
        // The receiver's brackets are not the call's: `Array<number>.reduce`
        // is a name a parser is already happy with.
        assert_eq!(split_head_generics("Array<number>.reduce(a: A): B"), None);
        // A construct signature has them, and no name at all in front.
        assert_eq!(
            split_head_generics("new <string, number>(iterable?: I) => Map<string, number>"),
            Some((
                "new (iterable?: I) => Map<string, number>".to_string(),
                "<string, number>"
            ))
        );
        // Nothing in front of them: leaving it alone is always allowed.
        assert_eq!(split_head_generics("<T>(a: A): B"), None);
    }

    /// The shapes `typescript-language-server` actually answers with, as
    /// captured from it: a type argument that is a literal, a tuple, or a
    /// construct signature's list. Every one of these used to arrive
    /// unformatted, because the line it was in would not parse.
    #[test]
    fn real_instantiated_signatures_come_back_wrapped() {
        if attempt(Language::TypeScript, "const x: number", 60).is_none() {
            eprintln!("no prettier; skipped");
            return;
        }
        // A string literal where a type parameter's name would be.
        let literal = r#"(method) ParentNode.querySelectorAll<"div">(selectors: "div", andAnother: "span"): NodeListOf<HTMLDivElement>"#;
        let out = run(Language::TypeScript, literal, 60).unwrap();
        assert!(
            out.starts_with(r#"(method) ParentNode.querySelectorAll<"div">("#),
            "{out}"
        );
        assert!(out.lines().count() > 1, "{out}");
        // A tuple, with the server's footnote after it.
        let tuple = "(method) PromiseConstructor.all<[]>(values: [], andAnotherArgument: SomethingLong): Promise<[]> (+1 overload)";
        let out = run(Language::TypeScript, tuple, 60).unwrap();
        assert!(out.starts_with("(method) PromiseConstructor.all<[]>("), "{out}");
        assert!(out.trim_end().ends_with("(+1 overload)"), "{out}");
        // A construct signature: no name, its own brackets, and an arrow for
        // the return type rather than a colon.
        let ctor = "new <string, number>(iterable?: Iterable<readonly [string, number]> | null | undefined) => Map<string, number>";
        let out = run(Language::TypeScript, ctor, 60).unwrap();
        assert!(out.starts_with("new <string, number>("), "{out}");
        assert!(out.trim_end().ends_with("=> Map<string, number>"), "{out}");
        assert!(out.lines().count() > 1, "{out}");
    }

    /// A block already formatted is not formatted again: the answer is kept,
    /// which is what stops signature help from spending a subprocess on every
    /// keystroke inside the same call.
    #[test]
    fn an_answer_is_kept_for_the_next_time_it_is_asked() {
        let code = "(method) Memo.remembered(argument: SomethingWithAVeryLongName, second: AlsoLong): void";
        let first = run(Language::TypeScript, code, 60);
        let kept = ANSWERS
            .lock()
            .unwrap()
            .iter()
            .any(|((language, block, width), _)| {
                *language == Language::TypeScript && block == code && *width == 60
            });
        assert!(kept, "the answer was not remembered");
        assert_eq!(run(Language::TypeScript, code, 60), first);
    }

    /// A class's own constructor, as a server describes it: a word in front
    /// of the name, which is not a thing any parser will take. It qualifies
    /// the name exactly as a dotted path does, and goes back the same way.
    #[test]
    fn a_constructor_is_a_call_with_a_word_in_front_of_it() {
        assert_eq!(
            split_call("constructor Widget(alpha: string): Widget"),
            Some(("constructor ", "Widget(alpha: string): Widget"))
        );
        if attempt(Language::TypeScript, "const x: number", 60).is_none() {
            eprintln!("no prettier; skipped");
            return;
        }
        let hover = "constructor Widget(alpha: string, beta: number, gamma: Record<string, unknown>): Widget";
        let out = run(Language::TypeScript, hover, 60).unwrap();
        assert!(out.starts_with("constructor Widget("), "{out}");
        assert!(out.trim_end().ends_with("): Widget"), "{out}");
        assert!(out.lines().count() > 1, "{out}");
    }

    /// The formatter is told a width about the string it is *given*, and what
    /// comes back is longer than that by everything put back on it. A line
    /// that overran is asked for again, narrower by what it overran by.
    #[test]
    fn a_line_that_still_does_not_fit_is_asked_for_again() {
        if attempt(Language::TypeScript, "const x: number", 60).is_none() {
            eprintln!("no prettier; skipped");
            return;
        }
        // 71 characters of line around 57 characters of declaration: the
        // formatter had nothing to do, and the popup broke it at a space.
        let hover = "(local function) runUpdates<void>(fn: () => void, init?: boolean): void";
        let out = run(Language::TypeScript, hover, 60).unwrap();
        assert!(out.starts_with("(local function) runUpdates<void>("), "{out}");
        assert!(out.trim_end().ends_with("): void"), "{out}");
        assert!(longest(&out) <= 60, "{out}");
        // And the one that already fitted is not broken any harder for it:
        // what goes back on lands on the first line, and the arguments under
        // it keep the whole width.
        let tall = "(method) ObjectConstructor.fromEntries<T = any>(entries: Iterable<readonly [PropertyKey, T]>): {\n    [k: string]: T;\n} (+1 overload)";
        let out = run(Language::TypeScript, tall, 60).unwrap();
        assert!(
            out.contains("entries: Iterable<readonly [PropertyKey, T]>"),
            "the argument was broken up: {out}"
        );
    }

    /// A language nobody has a formatter for has nothing run for it.
    #[test]
    fn only_languages_with_a_formatter_are_offered_one() {
        assert!(formatters(Language::PlainText, 80).is_empty());
        assert!(!formatters(Language::Rust, 80).is_empty());
        // The width the popup asked for reaches the command.
        let rust = formatters(Language::Rust, 72).remove(0);
        assert!(rust.iter().any(|a| a.contains("max_width=72")), "{rust:?}");
    }
    // -----------------------------------------------------------------------
    // Laying a whole document out.

    /// Make the changes, the way `AppState::apply_splices` does — back to
    /// front, so every offset is still true when its splice runs. Every test
    /// below ends here: a diff that does not reproduce the formatter's answer
    /// exactly is a diff that would corrupt the user's file.
    fn applied(before: &str, splices: &[Splice]) -> String {
        let mut chars: Vec<char> = before.chars().collect();
        let mut splices = splices.to_vec();
        splices.sort_by_key(|s| s.start);
        for splice in splices.iter().rev() {
            let text: Vec<char> = splice.text.chars().collect();
            chars.splice(splice.start..splice.end, text);
        }
        chars.into_iter().collect()
    }

    /// Whatever the two texts are, the edits turn one into the other.
    fn round_trips(before: &str, after: &str) -> Vec<Splice> {
        let out = splices(before, after);
        assert_eq!(applied(before, &out), after, "edits do not reproduce the answer");
        // Disjoint and in order, which is what the state's overlap check and
        // the back-to-front application both assume.
        for pair in out.windows(2) {
            assert!(pair[0].end <= pair[1].start, "overlapping edits: {out:?}");
        }
        out
    }

    /// A file the formatter had nothing to say about is not an edit, not a
    /// transaction, and not an undo step.
    #[test]
    fn nothing_changed_is_no_edits() {
        assert!(splices("a\nb\nc\n", "a\nb\nc\n").is_empty());
        assert!(splices("", "").is_empty());
    }

    /// The lines that did not move are not touched, so the carets in them do
    /// not move either.
    #[test]
    fn only_what_changed_is_edited() {
        let before = "one\ntwo\nthree\nfour\nfive\n";
        let after = "one\ntwo\nTHREE\nfour\nfive\n";
        let out = round_trips(before, after);
        assert_eq!(out.len(), 1);
        // The terminator the two lines have in common comes off the end, so
        // what is replaced is the word and not the line — which is what leaves
        // a caret sitting after it where it was.
        assert_eq!(&before[out[0].start..out[0].end], "three");
        assert_eq!(out[0].text, "THREE");
    }

    /// The case the whole within-line trim exists for: a line re-indented is
    /// an edit of its indentation, not of the line.
    #[test]
    fn re_indenting_edits_the_indentation() {
        let before = "fn f() {\n    let x = 1;\n}\n";
        let after = "fn f() {\n\tlet x = 1;\n}\n";
        let out = round_trips(before, after);
        assert_eq!(out.len(), 1);
        assert_eq!(&before[out[0].start..out[0].end], "    ");
        assert_eq!(out[0].text, "\t");
    }

    /// Lines added, lines taken away, and lines moved about — each of them a
    /// run of its own rather than one replacement of everything between the
    /// first and last change.
    #[test]
    fn scattered_changes_stay_scattered() {
        let before = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let after = "a\nB\nc\nd\ne\nf\nG\nh\n";
        let out = round_trips(before, after);
        assert_eq!(out.len(), 2, "{out:?}");
        // Pure insertion, pure deletion, and one of each at the ends.
        round_trips("a\nc\n", "a\nb\nc\n");
        round_trips("a\nb\nc\n", "a\nc\n");
        round_trips("", "a\n");
        round_trips("a\n", "");
        round_trips("a\nb\n", "b\na\n");
    }

    /// A file with no trailing newline, one that gains one, and one that loses
    /// it: the last line is a line like any other.
    #[test]
    fn the_last_line_is_a_line() {
        round_trips("a\nb", "a\nb\n");
        round_trips("a\nb\n", "a\nb");
        round_trips("a", "b");
    }

    /// Past the ceiling the answer is one replacement of everything between
    /// the parts that did match — still exactly the formatter's text, which is
    /// the only thing that must never give.
    #[test]
    fn too_far_apart_is_one_edit() {
        let before: String = (0..200).map(|n| format!("line {n}\n")).collect();
        let after: String = (0..200).map(|n| format!("{n} enil\n")).collect();
        // The real ceiling is two thousand lines; this asks the same question
        // at a size a test can read.
        assert!(myers(
            &before.split_inclusive('\n').collect::<Vec<_>>(),
            &after.split_inclusive('\n').collect::<Vec<_>>(),
            8
        )
        .is_none());
        round_trips(&before, &after);
    }

    /// Every pair of a set of small texts, both ways round. The one property
    /// that matters is that the edits reproduce the answer, and a hundred
    /// cases ask it of every shape at once.
    #[test]
    fn every_pair_round_trips() {
        let texts = [
            "",
            "a\n",
            "a\nb\n",
            "b\na\n",
            "a\nb\nc\n",
            "a\nc\n",
            "c\n",
            "a\na\na\n",
            "\n\n\n",
            "a\nb\nc\nd\ne\n",
            "e\nd\nc\nb\na\n",
            "  a\n  b\n",
            "\ta\n\tb\n",
            "a",
            "aa\nbb\ncc",
        ];
        for before in texts {
            for after in texts {
                round_trips(before, after);
            }
        }
    }

    /// A document that ends its lines with CRLF comes back with CRLF, and only
    /// the line that changed is an edit — not every line in the file, which is
    /// what a formatter's bare `\n` would otherwise make of it.
    #[test]
    fn a_crlf_document_stays_crlf() {
        let before = "a\r\nb\r\nc\r\n";
        // What a formatter hands back, having converted the lot.
        let said = "a\nB\nc\n";
        let after = reencode(said, "\r\n");
        assert_eq!(after, "a\r\nB\r\nc\r\n");
        let out = round_trips(before, &after);
        assert_eq!(out.len(), 1);
        assert_eq!(&before[out[0].start..out[0].end], "b");
    }

    /// And a document that ends them with LF is not given a formatter's stray
    /// carriage returns either.
    #[test]
    fn an_lf_document_stays_lf() {
        assert_eq!(reencode("a\r\nb\r\n", "\n"), "a\nb\n");
        assert_eq!(reencode("a\nb\n", "\n"), "a\nb\n");
        assert_eq!(reencode("a\rb\r", "\r"), "a\rb\r");
    }

    /// The substitutions go anywhere inside a word, so a flag that takes its
    /// value with an `=` is still one argument.
    #[test]
    fn the_substitutions_are_inside_a_word() {
        let job = Job {
            path: std::path::PathBuf::from("/a b/c.ts"),
            text: ropey::Rope::new(),
            ending: "\n",
            tabs: true,
            tab_width: 4,
            timeout_ms: 1000,
            formatters: Vec::new(),
        };
        assert_eq!(expand("--assume-filename={file}", &job), "--assume-filename=/a b/c.ts");
        assert_eq!(expand("{dir}", &job), "/a b");
        assert_eq!(expand("{tabs}", &job), "true");
        assert_eq!(expand("{tab_width}", &job), "4");
        assert_eq!(expand("--stdin", &job), "--stdin");
    }

    /// `when` and `unless` are the two halves of "does this entry answer
    /// here": both walk up from the file, and an entry that says neither
    /// always answers.
    #[test]
    fn a_condition_is_looked_for_above_the_file() {
        let root = crate::testing::temp_path("format-when");
        let deep = root.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(root.join("biome.json"), "{}").unwrap();

        let entry = |when: &[&str], unless: &[&str]| crate::user::format::Formatter {
            when: when.iter().map(|n| (*n).to_string()).collect(),
            unless: unless.iter().map(|n| (*n).to_string()).collect(),
            ..Default::default()
        };
        assert!(answers_here(&entry(&[], &[]), &deep), "nothing said always answers");
        assert!(answers_here(&entry(&["biome.json"], &[]), &deep), "found above");
        assert!(!answers_here(&entry(&["nothing-is-called-this"], &[]), &deep));
        // And backwards: an entry stands aside where the name it names is
        // above the file, and answers where it is not.
        assert!(!answers_here(&entry(&[], &["biome.json"]), &deep), "stood aside");
        assert!(answers_here(&entry(&[], &["nothing-is-called-this"]), &deep));
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The whole point of `unless`, end to end: a markdown file in a project
    /// with no prettier config gets the entry that wraps its prose, and the
    /// same file under a `.prettierrc` gets the plain entry behind it, which
    /// lets the project's own config say what happens.
    #[test]
    fn an_entry_stands_aside_for_a_project_that_has_said() {
        let root = crate::testing::temp_path("format-unless");
        let plain = root.join("plain");
        let configured = root.join("configured");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&configured).unwrap();
        std::fs::write(configured.join(".prettierrc"), "{}").unwrap();

        let config = crate::user::format::Format::default();
        let chosen = |dir: &std::path::Path| -> String {
            let path = dir.join("notes.md");
            config
                .candidates(&path, Some("Markdown"))
                .into_iter()
                .find(|f| answers_here(f, dir))
                .map(|f| f.name.clone())
                .unwrap_or_default()
        };
        assert_eq!(chosen(&plain), "prettier (markdown)");
        assert_eq!(chosen(&configured), "prettier");
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The config a name cannot see, asked of prettier itself: a `prettier`
    /// key inside a `package.json` is a project that has said what it wants,
    /// and no list of file names can tell that `package.json` from the one
    /// every other JavaScript project has.
    #[test]
    fn the_tool_is_asked_about_the_config_a_name_cannot_see() {
        if resolve("prettier", std::path::Path::new("/")).is_none() {
            eprintln!("no prettier; skipped");
            return;
        }
        let root = crate::testing::temp_path("format-unless-run");
        let plain = root.join("plain");
        let inside = root.join("inside");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&inside).unwrap();
        // Says nothing about prettier, and must not be taken for a project
        // that has.
        std::fs::write(plain.join("package.json"), r#"{ "name": "plain" }"#).unwrap();
        std::fs::write(
            inside.join("package.json"),
            r#"{ "name": "inside", "prettier": { "proseWrap": "preserve" } }"#,
        )
        .unwrap();

        let config = crate::user::format::Format::default();
        let chosen = |dir: &std::path::Path| -> String {
            let path = dir.join("notes.md");
            let job = Job {
                path: path.clone(),
                text: ropey::Rope::new(),
                ending: "\n",
                tabs: false,
                tab_width: 4,
                timeout_ms: 30_000,
                formatters: Vec::new(),
            };
            config
                .candidates(&path, Some("Markdown"))
                .into_iter()
                .find(|f| answers_here(f, dir) && !stands_aside(f, &job, dir))
                .map(|f| f.name.clone())
                .unwrap_or_default()
        };
        assert_eq!(chosen(&plain), "prettier (markdown)", "nothing was said here");
        assert_eq!(chosen(&inside), "prettier", "the project said it in package.json");
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The project's own copy of a tool before whatever is on `PATH`: it is
    /// the version the project pins and the one its build runs.
    #[test]
    fn the_projects_own_copy_wins() {
        let root = crate::testing::temp_path("format-resolve");
        let deep = root.join("src");
        let bin = root.join("node_modules").join(".bin");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        // A name `PATH` certainly has, so the local one has something to beat.
        std::fs::write(bin.join("sh"), "").unwrap();

        assert_eq!(resolve("sh", &deep), Some(bin.join("sh")));
        // And with no project copy above it, whatever `PATH` finds — as a
        // path, so the child's own working directory cannot change what the
        // name means.
        let from_path = resolve("sh", std::path::Path::new("/")).expect("sh is on PATH");
        assert!(from_path.is_absolute() && from_path.is_file(), "{from_path:?}");
        assert_eq!(resolve("nothing-is-called-this", &deep), None);
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The whole path through a real subprocess: text in on stdin, text out on
    /// stdout, and a path with a space in it left alone — which is what
    /// spawning the argv rather than joining it with spaces buys.
    #[test]
    fn a_real_formatter_reads_stdin_and_writes_stdout() {
        let program = std::path::PathBuf::from("/usr/bin/tr");
        if !program.is_file() {
            eprintln!("no tr; skipped");
            return;
        }
        let cwd = std::env::temp_dir();
        let out = pipe(&program, &["a-z".into(), "A-Z".into()], &cwd, "hello\n", 5_000).unwrap();
        assert_eq!(out, "HELLO\n");
    }

    /// A path with a space in it is a path. The argv is spawned, never joined
    /// into a command line and handed to a shell — which is what the plugin
    /// this grew out of did, and what makes `/a folder/a file.md` arrive as
    /// two arguments and the formatter fail on a file that is perfectly fine.
    ///
    /// Proved by having the formatter read the file *by name*: `cat {file}`
    /// only produces the text if `{file}` reached it whole.
    #[test]
    fn a_path_with_a_space_in_it_survives() {
        let program = std::path::PathBuf::from("/usr/bin/cat");
        if !program.is_file() {
            eprintln!("no cat; skipped");
            return;
        }
        let root = crate::testing::temp_path("format spaces");
        let dir = root.join("a folder");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a file.md");
        std::fs::write(&path, "what is on disk\n").unwrap();

        let job = Job {
            path,
            text: ropey::Rope::from_str("what is in the buffer\n"),
            ending: "\n",
            tabs: false,
            tab_width: 4,
            timeout_ms: 5_000,
            formatters: vec![crate::user::format::Formatter {
                name: "cat".into(),
                command: vec!["/usr/bin/cat".into(), "{file}".into()],
                ..Default::default()
            }],
        };
        let Laid::Edits(edits) = perform(&job) else {
            panic!("the formatter did not answer — the path did not arrive whole")
        };
        assert_eq!(applied("what is in the buffer\n", &edits), "what is on disk\n");
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// More than a pipe buffer in both directions at once. Written the naive
    /// way — the whole of stdin, then the output — this hangs for ever, which
    /// is the reason the two are on threads of their own.
    #[test]
    fn a_document_bigger_than_a_pipe_does_not_deadlock() {
        let program = std::path::PathBuf::from("/usr/bin/cat");
        if !program.is_file() {
            eprintln!("no cat; skipped");
            return;
        }
        let big: String = (0..200_000).map(|n| format!("line {n}\n")).collect();
        assert!(big.len() > 1_000_000);
        let cwd = std::env::temp_dir();
        let out = pipe(&program, &[], &cwd, &big, 30_000).unwrap();
        assert_eq!(out.len(), big.len());
    }

    /// A formatter that says no says what it said, and one that will not
    /// finish is killed at the budget. Neither is allowed to become a hang.
    #[test]
    fn a_formatter_that_fails_or_hangs_is_an_answer() {
        let cwd = std::env::temp_dir();
        let refused = pipe(
            std::path::Path::new("/usr/bin/false"),
            &[],
            &cwd,
            "x\n",
            5_000,
        );
        if std::path::Path::new("/usr/bin/false").is_file() {
            assert!(refused.is_err(), "a non-zero exit is not an answer to apply");
        }
        // Nothing of that name: not installed, which is a different thing from
        // having run and failed, and is what makes the next entry get a turn.
        assert!(pipe(
            std::path::Path::new("/nothing/is/here"),
            &[],
            &cwd,
            "x\n",
            5_000
        )
        .is_err());
        let sleep = std::path::Path::new("/usr/bin/sleep");
        if sleep.is_file() {
            let started = std::time::Instant::now();
            let out = pipe(sleep, &["30".into()], &cwd, "", 250);
            assert!(out.is_err(), "the budget fired");
            assert!(started.elapsed() < std::time::Duration::from_secs(5), "and fired on time");
        }
    }

    /// A formatter that hands back nothing has lost the file, not laid it out.
    /// Never an edit that empties the buffer.
    #[test]
    fn an_empty_answer_is_refused() {
        let program = match std::path::Path::new("/usr/bin/true").is_file() {
            true => "/usr/bin/true",
            false => return,
        };
        let job = Job {
            path: std::env::temp_dir().join("empty.zzz"),
            text: ropey::Rope::from_str("fn main() {}\n"),
            ending: "\n",
            tabs: false,
            tab_width: 4,
            timeout_ms: 5_000,
            formatters: vec![crate::user::format::Formatter {
                name: "nothing".into(),
                command: vec![program.into()],
                ..Default::default()
            }],
        };
        assert!(matches!(perform(&job), Laid::Failed(_)), "an empty answer is refused");
    }

    /// An entry that matches but is not installed is not the end of the list:
    /// the next one gets a turn, and only when none of them answered is it
    /// declined — naming the one that was missing, so it can be said once.
    #[test]
    fn a_missing_program_lets_the_next_entry_answer() {
        let entry = |name: &str, command: &[&str]| crate::user::format::Formatter {
            name: name.into(),
            command: command.iter().map(|w| (*w).to_string()).collect(),
            ..Default::default()
        };
        let job = Job {
            path: std::env::temp_dir().join("a.zzz"),
            text: ropey::Rope::from_str("hello\n"),
            ending: "\n",
            tabs: false,
            tab_width: 4,
            timeout_ms: 5_000,
            formatters: vec![entry("ghost", &["nothing-is-called-this-either"])],
        };
        assert!(matches!(perform(&job), Laid::Declined(Some(name)) if name == "ghost"));

        if !std::path::Path::new("/usr/bin/tr").is_file() {
            return;
        }
        let job = Job {
            formatters: vec![
                entry("ghost", &["nothing-is-called-this-either"]),
                entry("tr", &["/usr/bin/tr", "a-z", "A-Z"]),
            ],
            ..job
        };
        let Laid::Edits(edits) = perform(&job) else {
            panic!("the second entry should have answered")
        };
        assert_eq!(applied("hello\n", &edits), "HELLO\n");
    }

}

