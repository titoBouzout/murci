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
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        // Not installed: the next way of reaching it, if there is one.
        let Ok(mut child) = child else { continue };
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(code.as_bytes());
        }
        drop(child.stdin.take());
        let Ok(output) = child.wait_with_output() else {
            continue;
        };
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        return (!text.trim().is_empty()).then_some(text);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

