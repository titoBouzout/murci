//! Upstream's own syntax tests, run against the set this editor ships.
//!
//! Every other test here was written by somebody who already believed what the
//! code does. These were written by the people who maintain the definitions,
//! against Sublime Text itself, and they say what a line of C# or Ruby is
//! *supposed* to come out with — scope by scope, column by column. There is no
//! other oracle for that, which is why the two questions this work kept
//! running into ("is version 2 right?", "did the prefilter break anything?")
//! were so hard to answer before it existed.
//!
//! The corpus is `.syntaxes/Tests/`, harvested by `build.rs` from the same
//! archive the definitions come out of. It is not compiled into anything and
//! nothing reads it at runtime.
//!
//! ### The format, which is Sublime's
//!
//! A test file is ordinary source code for its language, with assertions in
//! its comments:
//!
//! ```text
//! // SYNTAX TEST "Packages/JavaScript/JavaScript.sublime-syntax"
//! const x = 1;
//! // ^^^^^ keyword.declaration
//! //        ^ variable.other.readwrite - keyword
//! ```
//!
//! The first line names the definition and, by what precedes `SYNTAX TEST`,
//! the comment token every assertion line starts with. A `^^^` run tests the
//! columns directly above it; `<-` tests the column the comment token starts
//! at. What follows is a scope *selector* — several scopes to match, and `-`
//! for ones that must not. `@` labels a column range and `>` refers back to a
//! label; neither is checked here, but both have to be *recognised*, or the
//! line they are on is taken for source and every assertion after it is
//! measured against the wrong line.
//!
//! An assertion line is still part of the file — it is a comment, and the
//! parser has to go through it — but it is not what the next assertion tests
//! against. A line with code *and* an assertion on it is both.
//!
//! ### What this is not
//!
//! It is not a claim that the editor should pass everything. It does not:
//! `report` below is a number to move, not a bar that is met. Some of what
//! fails is a definition we skipped, some is `two-face` answering for a
//! language Sublime also ships tests for, and some is real. The value is that
//! the number is *there* — a change that makes the colouring worse in a
//! language nobody opened this week now has something to fail.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use syntect::highlighting::ScopeSelectors;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};

/// What a run of the corpus came to.
pub struct Report {
    pub files: usize,
    /// Files that name a definition this set does not have, or that ask for a
    /// kind of test this is not — `reindent`, `partial-symbols` and the like,
    /// which Sublime gates behind a modifier in the header.
    pub skipped: usize,
    pub assertions: usize,
    pub failures: usize,
    /// Per file, worst first: how many of its assertions failed, and of how
    /// many. A ranking rather than a list, because the tail is long.
    pub worst: Vec<(String, usize, usize)>,
    /// A few failures in full, so a regression names itself rather than
    /// producing a number that is one bigger than yesterday's.
    pub examples: Vec<String>,
}

impl Report {
    pub fn rate(&self) -> f64 {
        match self.assertions {
            0 => 0.0,
            total => (total - self.failures) as f64 * 100.0 / total as f64,
        }
    }

}

/// Runs every test file under `root` against `set`.
///
/// `$TEXTEDITOR_CONFORMANCE` narrows it to the files whose path contains that
/// text, and makes it keep every failure rather than two per file. Diagnosing
/// one language means reading its failures in order, and a hundred and sixty
/// thousand of them is not a list anybody reads.
pub fn run(root: &Path, set: &SyntaxSet) -> Report {
    let only = std::env::var("TEXTEDITOR_CONFORMANCE").unwrap_or_default();
    let mut files = Vec::new();
    collect(root, &mut files);
    files.retain(|path| only.is_empty() || path.to_string_lossy().contains(&only));
    files.sort();

    let mut report = Report {
        files: 0,
        skipped: 0,
        assertions: 0,
        failures: 0,
        worst: Vec::new(),
        examples: Vec::new(),
    };
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let name = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        match check(&text, set, &name, !only.is_empty()) {
            None => report.skipped += 1,
            Some(one) => {
                report.files += 1;
                report.assertions += one.assertions;
                report.failures += one.failures;
                if one.failures > 0 {
                    report.worst.push((name, one.failures, one.assertions));
                    report.examples.extend(one.examples);
                }
            }
        }
    }
    report.worst.sort_by_key(|(_, failed, _)| std::cmp::Reverse(*failed));
    report
}

struct FileOutcome {
    assertions: usize,
    failures: usize,
    examples: Vec<String>,
}

/// The header: which definition, which comment token, and whether this is a
/// scope test at all.
struct Header<'a> {
    /// What every assertion line starts with — `//`, `#`, `<!--`, `T:`.
    token: &'a str,
    /// The closing one, for a language whose comments have to be closed. The
    /// selector text ends where it begins.
    close: Option<&'a str>,
    syntax: &'a str,
}

fn header(first: &str) -> Option<Header<'_>> {
    let at = first.find("SYNTAX TEST")?;
    let token = first[..at].trim();
    if token.is_empty() {
        return None;
    }
    let rest = &first[at + "SYNTAX TEST".len()..];
    let quote = rest.find('"')?;
    // Anything between `SYNTAX TEST` and the path is a modifier, and a
    // modifier means this file is about indentation or symbols rather than
    // scopes. Sublime has several and adds more; not knowing which is fine,
    // since the answer for all of them is the same.
    if !rest[..quote].trim().is_empty() {
        return None;
    }
    let after = &rest[quote + 1..];
    let end = after.find('"')?;
    let syntax = &after[..end];
    // A closing comment token, if the language needs one: punctuation only, so
    // that the `dotnet run` in `#! SYNTAX TEST "…" dotnet run` is not taken
    // for one.
    let close = after[end + 1..]
        .split_whitespace()
        .next()
        .filter(|word| !word.chars().any(|c| c.is_alphanumeric() || c == '_'));
    Some(Header {
        token,
        close,
        syntax,
    })
}

/// What an assertion line says.
struct Assertion<'a> {
    /// In characters, over the line being tested.
    from: usize,
    to: usize,
    selector: &'a str,
    /// Nothing but the assertion on this line, so it is not itself source.
    only: bool,
    /// `@` or `>`: recognised, not checked.
    reference: bool,
}

fn assertion<'a>(header: &Header<'_>, line: &'a str) -> Option<Assertion<'a>> {
    let at = line.find(header.token)?;
    let before = &line[..at];
    let after = &line[at + header.token.len()..];
    let space = after.len() - after.trim_start().len();
    let marker = after.trim_start();

    // Where the marker starts, in characters over the line.
    let column = before.chars().count() + header.token.chars().count() + space;
    let (from, to, rest, reference) = if let Some(rest) = marker.strip_prefix("<-") {
        // `<-` is about the column the comment token itself starts at.
        (before.chars().count(), before.chars().count() + 1, rest, false)
    } else if marker.starts_with('^') {
        let carets = marker.chars().take_while(|c| *c == '^').count();
        (column, column + carets, &marker[carets..], false)
    } else if marker.starts_with('@') || marker.starts_with('>') {
        let run = marker
            .chars()
            .take_while(|c| *c == marker.chars().next().unwrap())
            .count();
        // A marker only counts when something separates it from what follows,
        // or Ruby's `#@var` and a JSDoc `// @param` are read as assertions.
        let rest = &marker[run..];
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (column, column + run, rest, true)
    } else {
        return None;
    };

    // The selector stops at the closing comment token, and what is after that
    // decides whether the line is only an assertion.
    let (selector, tail) = match header.close.and_then(|close| rest.find(close)) {
        Some(end) => (&rest[..end], rest[end..].trim()),
        None => (rest, ""),
    };
    Some(Assertion {
        from,
        to,
        selector,
        only: before.trim().is_empty()
            && (tail.is_empty() || tail == header.close.unwrap_or_default()),
        reference,
    })
}

/// The scope stack at every character of the line, including its newline —
/// which assertions do run past the end of, and are meant to.
fn columns(ops: &[(usize, syntect::parsing::ScopeStackOp)], line: &str, stack: &mut ScopeStack) -> Vec<Vec<Scope>> {
    let mut out: Vec<Vec<Scope>> = Vec::with_capacity(line.len());
    let mut byte = 0usize;
    for (offset, op) in ops {
        while byte < *offset && byte < line.len() {
            if line.is_char_boundary(byte) {
                out.push(stack.as_slice().to_vec());
            }
            byte += 1;
        }
        let _ = stack.apply(op);
    }
    while byte < line.len() {
        if line.is_char_boundary(byte) {
            out.push(stack.as_slice().to_vec());
        }
        byte += 1;
    }
    out
}

fn check(text: &str, set: &SyntaxSet, name: &str, every: bool) -> Option<FileOutcome> {
    let first = text.lines().next()?;
    let header = header(first)?;
    // By path first — the header names the file, and that is exact. By the
    // file's stem otherwise, which is how a definition `two-face` supplied
    // answers for a language Sublime also ships tests for.
    let syntax = set.find_syntax_by_path(header.syntax).or_else(|| {
        let stem = Path::new(header.syntax).file_stem()?.to_string_lossy();
        set.find_syntax_by_name(&stem)
    })?;

    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut under_test: Vec<Vec<Scope>> = Vec::new();
    let mut tested_line = String::new();
    let mut out = FileOutcome {
        assertions: 0,
        failures: 0,
        examples: Vec::new(),
    };

    for (number, line) in text.split_inclusive('\n').enumerate() {
        let bare = line.trim_end_matches(['\n', '\r']);
        let found = assertion(&header, bare);
        if let Some(a) = &found
            && !a.reference
            && !under_test.is_empty()
        {
            // `ScopeSelectors` wants an exclusion to start with a space, and
            // upstream writes `^^^-comment` as often as `^^^ - comment`.
            if let Ok(selector) = ScopeSelectors::from_str(&format!(" {}", a.selector)) {
                for column in a.from..a.to {
                    let here = under_test
                        .get(column)
                        .or_else(|| under_test.last())
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    out.assertions += 1;
                    if selector.does_match(here).is_none() {
                        out.failures += 1;
                        if every || out.examples.len() < 2 {
                            out.examples.push(format!(
                                "{name}:{} column {column} of {:?}\n      wanted {:?}\n      got    {:?}",
                                number + 1,
                                tested_line.trim_end(),
                                a.selector.trim(),
                                here.iter()
                                    .map(|s| s.build_string())
                                    .collect::<Vec<_>>()
                                    .join(" "),
                            ));
                        }
                    }
                }
            }
        }

        // Every line is parsed, assertion or not: they are comments in the
        // file and the state has to go through them. What an assertion line is
        // not is the line the *next* assertion is about.
        let only = found.as_ref().is_some_and(|a| a.only);
        let ops = state.parse_line(line, set).ok()?;
        match only {
            true => {
                for (_, op) in &ops {
                    let _ = stack.apply(op);
                }
            }
            false => {
                under_test = columns(&ops, line, &mut stack);
                tested_line = bare.to_string();
            }
        }
    }
    Some(out)
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type().is_ok_and(|t| t.is_dir()) {
            true => collect(&path, out),
            false => out.push(path),
        }
    }
}
