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
//! thread: the popup opens with what the server said, this runs behind it, and
//! the answer arrives as an `Action` like every other worker's.

use std::io::Write;
use std::process::{Command, Stdio};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::state::document::DocId;
use crate::syntax::{markdown, Language};

/// Fenced blocks formatted in one reply. A server that sends more than this is
/// not sending a signature any more.
const MAX_BLOCKS: usize = 8;
/// Characters in a block worth handing to a formatter.
const MAX_CODE: usize = 20_000;

/// Format the fenced code in a hover reply, then rebuild the document it
/// becomes. Nothing is sent when no formatter is installed or none of them
/// changed anything — the popup already shows the unformatted text, and
/// replacing it with itself would only be a flicker.
pub fn compose(
    actions: &Sender<Action>,
    doc: DocId,
    markdown: String,
    language: Language,
    width: usize,
) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let formatted = format_fences(&markdown, language, width);
        if formatted == markdown {
            return;
        }
        let rendered = markdown::render(&formatted, language);
        let _ = actions.send(Action::Recompose {
            doc,
            text: rendered.text,
            segments: rendered.segments,
            emphasis: rendered.emphasis,
        });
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
    if let Some(text) = attempt(language, code, width) {
        return Some(text);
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

