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

use std::io::Write;
use std::process::{Command, Stdio};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::syntax::Language;

/// Fenced blocks formatted in one reply. A server that sends more than this is
/// not sending a signature any more.
const MAX_BLOCKS: usize = 8;
/// Characters in a block worth handing to a formatter.
const MAX_CODE: usize = 20_000;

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

/// Hand the code to the first formatter that is installed. `None` when none
/// are, when it failed, or when it had nothing to say — a formatter that
/// errors on a fragment (which a hover signature often is) leaves the
/// fragment alone.
fn run(language: Language, code: &str, width: usize) -> Option<String> {
    // A tag is a word in brackets a language server puts in front of what it
    // is describing — `(property)`, `(method)`, `(parameter)`. It is prose, and
    // no formatter will parse a line that starts with it, so it comes off
    // before and goes back on after. Which also means the whole-block attempt
    // is not worth making: it can only fail.
    let (tag, rest) = split_tag(code);
    let formatted = match tag {
        Some(_) => None,
        None => attempt(language, code, width),
    };
    if let Some(text) = formatted {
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
    // Whatever is left of a declaration nobody will parse, the *type* in it
    // still parses on its own — and the type is the part worth wrapping, since
    // that is where a server puts everything it knows. So the name keeps its
    // line and the type gets formatted under it.
    //
    // Only for a one-line fragment: several lines are a shape somebody already
    // chose, and cutting one of them in half would be undoing that.
    if !splits_types(language) || rest.trim().lines().count() != 1 {
        return None;
    }
    let rest = rest.trim();
    let (name, text) = match split_annotation(rest) {
        Some((name, ty)) => (name.to_string(), format_type(ty, width)?),
        // Not a name and a type but a call: `Root.dispose(a: A): void`. Its
        // own name makes it a function declaration, which is a thing that
        // parses, and the qualifier in front of it goes back afterwards.
        None => {
            let (qualifier, signature) = split_call(rest)?;
            let text = attempt(Language::TypeScript, &format!("function {signature}"), width)?;
            let text = unsemicolon(signature, text);
            let text = text.trim_end().strip_prefix("function ")?.to_string();
            return Some(join(tag, &format!("{qualifier}{text}")));
        }
    };
    Some(join(tag, &format!("{name}: {}", text.trim_end())))
}

/// Put a server's tag back in front of what was formatted without it.
fn join(tag: Option<&str>, code: &str) -> String {
    match tag {
        Some(tag) => format!("{tag} {code}"),
        None => code.to_string(),
    }
}

/// `Root.dispose(a: A): void` -> what qualifies the name, and the call from
/// the name onwards. `None` when the head is anything but a plain dotted path:
/// a generic method or an expression put back together would be invented
/// syntax, and leaving it alone is always allowed.
fn split_call(code: &str) -> Option<(&str, &str)> {
    let open = code.find('(')?;
    let head = &code[..open];
    let cut = head.rfind('.').map(|i| i + 1).unwrap_or(0);
    let name = &head[cut..];
    (!name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
    .then_some((&code[..cut], &code[cut..]))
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
fn attempt(language: Language, code: &str, width: usize) -> Option<String> {
    for argv in formatters(language, width) {
        let (program, args) = argv.split_first()?;
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        if let Some(stdin) = child.stdin.as_mut() {
            let _ = stdin.write_all(code.as_bytes());
        }
        drop(child.stdin.take());
        let Ok(output) = child.wait_with_output() else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        if text.trim().is_empty() {
            continue;
        }
        return Some(text);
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

