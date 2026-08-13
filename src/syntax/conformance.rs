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
//! for ones that must not.
//!
//! **`@` is a symbol assertion, and `>` is not an assertion at all.** Both
//! were guessed at here — "`@` labels a column range and `>` refers back to a
//! label" — and both guesses were wrong. They were asked of Sublime Text
//! instead (`tools/sublime-oracle/probes/at_marker_*.probe` and
//! `gt_marker_*.probe`), which is upstream's #647:
//!
//! - `@@@@` asserts the **symbol index**, and what follows it is one of
//!   `none`, `local-definition`, `global-definition`, `definition` or
//!   `reference` — never a scope selector, which ST rejects outright as an
//!   "unknown symbol specifier". ST counts one as an assertion, and its line
//!   is not source. There is no symbol index here — `syntect` has none and
//!   neither has this editor — so they cannot be answered, and they are
//!   counted into `Report::symbol` and reported on their own rather than
//!   quietly passing.
//! - `>>>>` is ordinary text. On its own it runs nothing, and the line it is
//!   on **is** what the next assertion is measured against — including
//!   directly after an `@` line, which was the last way it could have been a
//!   reference to a label. So it is source here too; treating it as an
//!   assertion line was measuring the next assertion against the wrong line.
//!
//! An assertion line is still part of the file — it is a comment, and the
//! parser has to go through it — but it is not what the next assertion tests
//! against. **And it is one only when nothing but whitespace comes before the
//! comment token**, which is upstream's #674 and was asked of Sublime Text
//! rather than argued: `probes/prefixed_assertion.probe` puts two of them
//! behind a `b ` and ST runs *zero* assertions on the file. A testtoken that
//! turns up in the middle of a line is a coincidence, and reading it as an
//! assertion both invents failures and pins the next real assertion to the
//! wrong line — 17 of Markdown's were that, where a blockquote puts a `>` in
//! front of every `|`.
//!
//! ### What this is not
//!
//! It is not a claim that the editor should pass everything. It does not:
//! `report` below is a number to move, not a bar that is met. Some of what
//! fails is a definition we skipped, some is a third-party definition
//! answering for a language Sublime also ships tests for, and some is real. The value is that
//! the number is *there* — a change that makes the colouring worse in a
//! language nobody opened this week now has something to fail.
//!
//! ### And it says when the number does not mean what it looks like
//!
//! Two things here are not colouring failures and must not be counted as
//! though they were, so both are reported on their own:
//!
//! - **A parse error** (`Report::stopped`). The file is measured as far as it
//!   got and named, rather than being dropped into `skipped` where it looked
//!   like a file with no test header.
//! - **A scope stack that diverged** (`Report::diverged`, and see `faithful`).
//!   Past the first one, every assertion in the file is measured against the
//!   wrong scopes, so its failure count says how long the file is and not how
//!   badly it is coloured.
//!
//! Both used to be swallowed — `.ok()?` and `let _ = stack.apply(op)` — which
//! is why a language could sit at the top of the ranking for a reason that was
//! not about its definition at all.

use std::path::{Path, PathBuf};
use std::str::FromStr;

use syntect::highlighting::ScopeSelectors;
use syntect::parsing::{ClearAmount, ParseState, Scope, ScopeStack, ScopeStackOp, SyntaxSet};

/// What a run of the corpus came to.
pub struct Report {
    pub files: usize,
    /// Files that name a definition this set does not have, or that ask for a
    /// kind of test this is not — `reindent`, `partial-symbols` and the like,
    /// which Sublime gates behind a modifier in the header.
    ///
    /// Only those. A file the parser *failed* on is not skipped — it is in
    /// `stopped`, with everything it asserted before it died still counted.
    pub skipped: usize,
    pub assertions: usize,
    pub failures: usize,
    /// Files where the parser returned an error partway through, with where
    /// and why. One line each, and every one of them is a bug rather than a
    /// fact about the corpus: `ParsingError` is a missing context, a popped
    /// main, or an unresolved reference, and none of those are the test file's
    /// fault.
    pub stopped: Vec<String>,
    /// Lines the parser corrected after handing them back, because a cross-line
    /// `fail` rewound to a branch point above them. Applying these is the
    /// difference between measuring what the file comes out as and measuring a
    /// provisional reading the parser itself had already abandoned.
    pub corrected: usize,
    /// Files where this harness's copy of the scope stack stopped agreeing
    /// with the parser's, worst first: how many ops, and the first one.
    ///
    /// **Their failure counts are artefacts and must not be read as
    /// colouring.** After the first of these, every assertion left in the file
    /// is measured against the wrong scopes — which is how one bad `pop`
    /// becomes ten thousand failures. See `faithful`.
    pub diverged: Vec<(String, usize, String)>,
    /// Per file, worst first: how many of its assertions failed, and of how
    /// many. A ranking rather than a list, because the tail is long.
    pub worst: Vec<(String, usize, usize)>,
    /// Per folder — one language, as upstream files them — how many
    /// assertions failed and how many were asked, in name order.
    ///
    /// This is what a regression is measured against, and the reason it is per
    /// folder rather than one total: nothing here has ever collapsed the whole
    /// corpus, and what *has* happened repeatedly is a change that fixed one
    /// language and broke another. Change 14 took 53 of ASP's with Rails';
    /// change 23 took Python's last one. A single number hides both halves of
    /// that; a number per folder shows them.
    pub per_folder: Vec<(String, usize, usize)>,
    /// A few failures in full, so a regression names itself rather than
    /// producing a number that is one bigger than yesterday's.
    pub examples: Vec<String>,
    /// Symbol assertions — `@` — which ST runs and this cannot: there is no
    /// symbol index here to ask. They are *not* in `assertions`, because a
    /// question nobody asked is not a question that passed, and they are
    /// reported so that "we check everything in the file" is never quietly
    /// untrue. Upstream's #647.
    pub symbol: usize,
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
/// text and `$TEXTEDITOR_CORPUS` to one folder — one language, as upstream
/// files them, which is what `make corpus LANG=Java` sets. Either makes the run
/// keep every failure rather than two per file: diagnosing one language means
/// reading its failures in order, and a hundred and sixty thousand of them is
/// not a list anybody reads.
///
/// The folder is matched on the name *relative to the root*, so `Java` is the
/// `Java/` folder and not every path with `Java` in it — `JavaScript/` is a
/// folder of its own and a substring away.
pub fn run(root: &Path, set: &SyntaxSet) -> Report {
    let only = std::env::var("TEXTEDITOR_CONFORMANCE").unwrap_or_default();
    let folder = std::env::var("TEXTEDITOR_CORPUS").unwrap_or_default();
    let mut files = Vec::new();
    collect(root, &mut files);
    files.retain(|path| {
        let name = path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
        (only.is_empty() || path.to_string_lossy().contains(&only))
            && (folder.is_empty() || folder_of(&name) == folder)
    });
    files.sort();
    let every = !only.is_empty() || !folder.is_empty();

    let mut report = Report {
        files: 0,
        skipped: 0,
        symbol: 0,
        assertions: 0,
        failures: 0,
        stopped: Vec::new(),
        corrected: 0,
        diverged: Vec::new(),
        worst: Vec::new(),
        per_folder: Vec::new(),
        examples: Vec::new(),
    };
    let mut folders: std::collections::BTreeMap<String, (usize, usize)> =
        std::collections::BTreeMap::new();
    for path in &files {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let name = path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        match check(&text, set, &name, every) {
            None => report.skipped += 1,
            Some(one) => {
                report.files += 1;
                report.assertions += one.assertions;
                report.symbol += one.symbol;
                report.failures += one.failures;
                report.stopped.extend(one.stopped);
                report.corrected += one.corrected;
                if let Some(first) = one.first_divergence {
                    report.diverged.push((name.clone(), one.diverged, first));
                }
                let folder = folders
                    .entry(folder_of(&name).to_string())
                    .or_insert((0, 0));
                folder.0 += one.failures;
                folder.1 += one.assertions;
                if one.failures > 0 {
                    report.worst.push((name, one.failures, one.assertions));
                    report.examples.extend(one.examples);
                }
            }
        }
    }
    report.per_folder = folders
        .into_iter()
        .map(|(name, (failed, total))| (name, failed, total))
        .collect();
    report.worst.sort_by_key(|(_, failed, _)| std::cmp::Reverse(*failed));
    report.diverged.sort_by_key(|(_, ops, _)| std::cmp::Reverse(*ops));
    report
}

struct FileOutcome {
    assertions: usize,
    failures: usize,
    examples: Vec<String>,
    /// Where the parser gave up on this file, if it did. What the file
    /// asserted before that point is still in `assertions` and `failures`:
    /// throwing a half-measured file away is what this replaced.
    stopped: Option<String>,
    /// Scope-stack ops this harness could not carry out faithfully, and the
    /// first of them.
    diverged: usize,
    first_divergence: Option<String>,
    /// Lines whose ops a cross-line `fail` rewrote after the fact.
    corrected: usize,
    /// Symbol assertions met and not asked. See `Report::symbol`.
    symbol: usize,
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
    // The closing comment token, if the language needs one: **everything** after
    // the quoted path, whatever it looks like.
    //
    // This used to keep only a first word of pure punctuation, so that the
    // `dotnet run` in `#! SYNTAX TEST "…" dotnet run` was not taken for a
    // closing token. That is exactly backwards, and it was upstream's #678 —
    // asked of Sublime Text rather than argued, with `tools/sublime-oracle/`:
    //
    // - a `foo` tail and a selector `keyword.foo.bar foo` **passes**, so an
    //   alphabetic tail is stripped just as `-->` is;
    // - a `dotnet run` tail and `keyword.foo.bar dotnet run` **passes**, so a
    //   multi-word tail is one token;
    // - a `foo` tail and `keyword.foo.bar variable.other.probe` — where the
    //   columns have only the first of those — **also passes**, and it can only
    //   do that if the selector was clipped at the *first* `foo`, leaving
    //   `keyword.`. Clipping a trailing occurrence instead would have left the
    //   whole selector, which cannot match.
    //
    // So the clip below is at the first occurrence, and mangling a scope name in
    // the process is not a bug here — it is what ST does, and it is why a file
    // like Clojure's shebang test passes there and failed here.
    let tail = after[end + 1..].trim();
    let close = (!tail.is_empty()).then_some(tail);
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
    /// A symbol assertion — `@`. Recognised so that its line is not taken for
    /// source, counted so that it is not taken for a pass: there is no symbol
    /// index here to ask.
    symbol: bool,
}

fn assertion<'a>(header: &Header<'_>, line: &'a str) -> Option<Assertion<'a>> {
    let at = line.find(header.token)?;
    let before = &line[..at];
    // Sublime's rule, asked of it: an assertion lives on a line that is nothing
    // but the comment token and the assertion. See the module docs and
    // `probes/prefixed_assertion.probe`.
    if !before.trim().is_empty() {
        return None;
    }
    let after = &line[at + header.token.len()..];
    let space = after.len() - after.trim_start().len();
    let marker = after.trim_start();

    // Where the marker starts, in characters over the line.
    let column = before.chars().count() + header.token.chars().count() + space;
    let (from, to, rest, symbol) = if let Some(rest) = marker.strip_prefix("<-") {
        // `<-` is about the column the comment token itself starts at.
        (before.chars().count(), before.chars().count() + 1, rest, false)
    } else if marker.starts_with('^') {
        let carets = marker.chars().take_while(|c| *c == '^').count();
        (column, column + carets, &marker[carets..], false)
    } else if marker.starts_with('@') {
        let run = marker.chars().take_while(|c| *c == '@').count();
        // A marker only counts when something separates it from what follows,
        // or Ruby's `#@var` and a JSDoc `// @param` are read as assertions.
        let rest = &marker[run..];
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        (column, column + run, rest, true)
    } else {
        // `>` was here too, as the other half of the guess about labels. ST
        // runs nothing on such a line and measures the next assertion against
        // it, so it falls through to source like any other text.
        return None;
    };

    // The selector stops at the closing comment token, and what is after that
    // decides whether the line is only an assertion.
    let (selector, tail) = match header.close.and_then(|close| rest.find(close)) {
        Some(end) => (&rest[..end], rest[end..].trim()),
        None => (rest, ""),
    };
    // Nothing is left to decide: a line that got this far has nothing but
    // whitespace before the token, so it is an assertion and it is not source.
    // The leftover after the clip used to be consulted, which worked while a
    // closing token was punctuation at the end of the line; now that the clip
    // can land inside a scope name it is arbitrary text (`foo.bar foo`) and
    // that test would call a pure assertion line "source" and measure every
    // assertion after it against the wrong line.
    let _ = tail;
    Some(Assertion {
        from,
        to,
        selector,
        symbol,
    })
}

/// Applies one op to this harness's copy of the scope stack, and says whether
/// it could be carried out faithfully.
///
/// **Three ways it cannot, and only one of them is an `Err`.** `apply` reports
/// `NoClearedScopesToRestore` and nothing else: a `Pop(n)` deeper than the
/// stack is `Vec::pop` on an empty `Vec`, which is not an error, and a `Clear`
/// of more than is there is clamped on purpose ("don't try to clear more scopes
/// than are on the stack"). So the interesting failure is *silent*, and has to
/// be looked for rather than reported.
///
/// All three mean the same thing: the parser handed out more pops than pushes,
/// so from here this stack disagrees with the one the parser believes it has,
/// and **every assertion left in the file is measured against the wrong
/// scopes**. That is how a single bad `pop` becomes ten thousand failures that
/// read as bad colouring — which is exactly what upstream's #660, #665 and
/// #671 are (a `pop: N` landing on frames below the ones it meant), and
/// `let _ = stack.apply(op)` here is why this harness could not tell them from
/// a definition that is simply wrong.
///
/// The op is applied either way, so a run behaves as it did; what is new is
/// that it is counted.
fn faithful(stack: &mut ScopeStack, op: &ScopeStackOp) -> Result<(), String> {
    // Before, because applying it is what hides the evidence.
    let over = match op {
        ScopeStackOp::Pop(n) if *n > stack.len() => {
            Some(format!("pop of {n} with {} on the stack", stack.len()))
        }
        ScopeStackOp::Clear(ClearAmount::TopN(n)) if *n > stack.len() => {
            Some(format!("clear of {n} with {} on the stack", stack.len()))
        }
        _ => None,
    };
    let failed = stack.apply(op).err().map(|e| e.to_string());
    match over.or(failed) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// The scope stack at every character of the line, including its newline —
/// which assertions do run past the end of, and are meant to.
///
/// Returns the ops that could not be applied faithfully along with it; see
/// `faithful` for why they are worth carrying out of here.
fn columns(
    ops: &[(usize, ScopeStackOp)],
    line: &str,
    stack: &mut ScopeStack,
) -> (Vec<Vec<Scope>>, Vec<String>) {
    let mut out: Vec<Vec<Scope>> = Vec::with_capacity(line.len());
    let mut lost = Vec::new();
    let mut byte = 0usize;
    for (offset, op) in ops {
        while byte < *offset && byte < line.len() {
            if line.is_char_boundary(byte) {
                out.push(stack.as_slice().to_vec());
            }
            byte += 1;
        }
        if let Err(why) = faithful(stack, op) {
            lost.push(why);
        }
    }
    while byte < line.len() {
        if line.is_char_boundary(byte) {
            out.push(stack.as_slice().to_vec());
        }
        byte += 1;
    }
    (out, lost)
}

fn check(text: &str, set: &SyntaxSet, name: &str, every: bool) -> Option<FileOutcome> {
    let first = text.lines().next()?;
    let header = header(first)?;
    // By path first — the header names the file, and that is exact. By the
    // file's stem otherwise, which is how a third-party definition
    // answers for a language Sublime also ships tests for.
    let syntax = set.find_syntax_by_path(header.syntax).or_else(|| {
        let stem = Path::new(header.syntax).file_stem()?.to_string_lossy();
        set.find_syntax_by_name(&stem)
    })?;

    let mut out = FileOutcome {
        assertions: 0,
        symbol: 0,
        failures: 0,
        examples: Vec::new(),
        stopped: None,
        diverged: 0,
        first_divergence: None,
        corrected: 0,
    };

    // **Pass one: what the parser finally says about each line.**
    //
    // A cross-line `fail` rewinds to a branch point on an earlier line and takes
    // another alternative, which changes the scopes of lines *already handed
    // back*. The parser reports that in `ParseLineOutput::replayed`, and this
    // used to be dropped — so a Haskell `data` declaration followed by
    //
    //     func
    //          :: Type
    //
    // was measured with `func` still inside `meta.declaration.data`, which is
    // what the uncorrected reading says and not what the file comes out as. ST
    // rewrites that line when the `::` arrives (probed: without the `::` it
    // agrees with the uncorrected reading, and our parser agrees with it there
    // too), so the correction is the answer and dropping it counted a right
    // parse as wrong.
    //
    // Hence two passes. No assertion can be evaluated while a branch opened
    // before its line is still open, and nothing here knows when that is, so the
    // file is parsed to the end first. `replayed` carries one vector per
    // buffered line, oldest first, and the buffered run ends at the line before
    // the one being parsed — measured, not assumed: a three-line reproduction
    // reports `replayed=[3]` on the line holding the `::`, for the single line
    // above it.
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut per_line: Vec<Vec<(usize, ScopeStackOp)>> = Vec::with_capacity(lines.len());
    let mut state = ParseState::new(syntax);
    for (number, line) in lines.iter().enumerate() {
        // A parse error stops this file and is reported as one. It used to be
        // `.ok()?`, which returned `None` — indistinguishable from a file with
        // no test header — and threw away every assertion the file had already
        // passed. The errors are ours, not the corpus's: a missing context, a
        // popped main, an unresolved reference.
        let parsed = match state.parse_line(line, set) {
            Ok(parsed) => parsed,
            Err(why) => {
                out.stopped = Some(format!("{name}:{}: {why}", number + 1));
                break;
            }
        };
        // Each correction names the line it replaces, so it is placed rather
        // than counted off the end. Positional pairing is a trap: a second
        // cross-line `fail` on one `parse_line` appends a second run, and the
        // i-th entry stops being the i-th buffered line — measured, that put one
        // line's ops on another's text and took ShellScript from 893 failing
        // assertions to 2,691.
        for (at, corrected) in parsed.replayed {
            // The parser counts from one.
            if let Some(slot) = at.checked_sub(1).and_then(|i| per_line.get_mut(i)) {
                out.corrected += 1;
                *slot = corrected;
            }
        }
        per_line.push(parsed.ops);
    }

    // **Pass two: the assertions, against those ops.**
    let mut stack = ScopeStack::new();
    let mut under_test: Vec<Vec<Scope>> = Vec::new();
    // The columns of the first line *after* the one under test, which is where a
    // past-EOL column is measured — see the lookup below. `None` until that line
    // has been parsed, which is why the loop parses before it asserts.
    let mut after_target: Option<Vec<Vec<Scope>>> = None;
    let mut tested_line = String::new();

    for (number, line) in lines.iter().enumerate().take(per_line.len()) {
        let bare = line.trim_end_matches(['\n', '\r']);
        let found = assertion(&header, bare);
        let only = found.is_some();

        // The ops come from the first pass, so they are the parser's *final*
        // word on this line — a cross-line `fail` may have rewritten them long
        // after the line went by.
        let (here_cols, lost) = columns(&per_line[number], line, &mut stack);
        out.diverged += lost.len();
        if out.first_divergence.is_none() {
            if let Some(why) = lost.first() {
                out.first_divergence = Some(format!("{name}:{}: {why}", number + 1));
            }
        }

        if let Some(a) = &found
            && a.symbol
        {
            // One per column, the unit every other count here is in.
            out.symbol += a.to - a.from;
        }

        if let Some(a) = &found
            && !a.symbol
            && !under_test.is_empty()
        {
            // `ScopeSelectors` wants an exclusion to start with a space, and
            // upstream writes `^^^-comment` as often as `^^^ - comment`.
            if let Ok(selector) = ScopeSelectors::from_str(&format!(" {}", a.selector)) {
                // Where a column past the end of the line under test is
                // measured. ST's `text_point(row, col)` overflows a column
                // beyond the row into the *next* row, so its syntax tests
                // evaluate a past-EOL assertion against the corresponding
                // column there — upstream's #654, and asked of ST rather than
                // argued: a `^^^^` run reaching past a two-character line came
                // back scoped as the comment on the line below, at
                // `column - last_end`, where `last_end` counts the target's
                // newline. This used to reuse the target's last column, which is
                // the consumed `\n` and carries whatever the EOL pop chain left.
                let overflow: &[Vec<Scope>] =
                    after_target.as_deref().unwrap_or(&here_cols);
                let last_end = under_test.len();
                for column in a.from..a.to {
                    let here = match column < last_end {
                        true => under_test.get(column).map(Vec::as_slice).unwrap_or(&[]),
                        // Nothing beyond one line of overflow: ST would carry on
                        // into the row after that, and no assertion in the corpus
                        // reaches so far. An empty stack fails loudly rather than
                        // matching something by accident.
                        false => overflow
                            .get(column - last_end)
                            .map(Vec::as_slice)
                            .unwrap_or(&[]),
                    };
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

        // Every line is parsed, assertion or not: they are comments in the file
        // and the state has to go through them. What an assertion line is *not*
        // is the line the next assertion is about — it is, though, the line a
        // past-EOL column of the current target lands on, and only the first
        // such line, however many assertions follow.
        match only {
            true => after_target = after_target.or(Some(here_cols)),
            false => {
                under_test = here_cols;
                tested_line = bare.to_string();
                after_target = None;
            }
        }
    }
    Some(out)
}

/// The folder a corpus file is filed under, which is its language.
///
/// Names here are relative to the corpus root, so the first component is the
/// folder — `C#/tests/syntax_test_scope_C#7.cs`. A file directly at the root
/// has none and is filed under `.`, which no table entry names, so it shows up
/// as a folder nobody has a number for rather than being counted into one.
fn folder_of(name: &str) -> &str {
    match name.split_once(['/', '\\']) {
        Some((folder, _)) => folder,
        None => ".",
    }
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

/// The reader of the assertion format, on files written for it.
///
/// This module is what a headline number rests on — "71.9% of upstream's
/// assertions pass" is only worth what its parsing of `^^^` and `<-` is worth,
/// and a harness that quietly mis-reads the format produces a number that
/// looks like a measurement. Every one of these is a file in the shape
/// Sublime's are, small enough to reason about in full.
#[cfg(test)]
mod tests {
    use super::*;
    use syntect::parsing::{SyntaxDefinition, SyntaxSetBuilder};

    /// A definition that scopes `a` and `b` differently, so an assertion can
    /// be right about one column and wrong about the next — and gives `//` a
    /// comment scope, so that a column past the end of a line, which lands on
    /// the assertion line below, has something of its own to be right about.
    fn set() -> SyntaxSet {
        let mut builder = SyntaxSetBuilder::new();
        builder.add_plain_text_syntax();
        builder.add(
            SyntaxDefinition::load_from_str(
                "%YAML 1.2\n---\nname: Tiny\nscope: source.tiny\nfile_extensions: [tiny]\ncontexts:\n  main:\n    - match: 'a+'\n      scope: keyword.a\n    - match: 'b+'\n      scope: keyword.b\n    - match: '//'\n      scope: punctuation.definition.comment\n      push:\n        - meta_scope: comment.line\n        - match: $\n          pop: true\n",
                true,
                None,
            )
            .expect("the definition loads"),
        );
        builder.build()
    }

    fn outcome(text: &str) -> FileOutcome {
        check(text, &set(), "test", true).expect("the header is read")
    }

    /// A column past the end of the line under test is the corresponding column
    /// of the **next row**, not the target's last scope.
    ///
    /// `text_point(row, col)` overflows a column beyond its row into the row
    /// below, and Sublime's syntax tests inherit that. Asked of ST rather than
    /// argued, three ways, and the probes are kept:
    /// `probes/past_eol_next_row.probe` passes for the comment scope of the
    /// assertion line below, `…_first_column.probe` fails for the
    /// `punctuation.definition.comment` that only that line's *first* column
    /// has, and `…_empty_line.probe` shows an empty target line has all of its
    /// assertion's columns compared rather than none.
    ///
    /// It is pinned here because it is the rule that is easy to get subtly
    /// wrong: porting it into upstream's own harness fixed the four files it
    /// was aimed at and broke seven others, and only a whole-corpus run said
    /// so.
    #[test]
    fn a_column_past_the_end_of_a_line_is_the_next_row() {
        // `bb` is two characters; the assertion's carets are at columns 3, 4
        // and 5, so all three land past its newline — on columns 0, 1 and 2 of
        // the line below, which is the assertion line itself: `/`, `/`, ` `.
        let next_row = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\nbb\n//  ^^^ comment.line\n");
        assert_eq!(next_row.assertions, 3);
        assert_eq!(next_row.failures, 0, "the overflow was not read on the next row");

        // The same three columns, asked for what only column 0 of that line
        // has. One of the three holds, two do not.
        let first_column = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\nbb\n//  ^^^ punctuation.definition.comment\n",
        );
        assert_eq!(first_column.failures, 2, "the mapping is not column-for-column");

        // And the target's own last scope is not what answers: `keyword.b` is
        // true of the line under test and of none of the overflow columns.
        let not_the_target = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\nbb\n//  ^^^ keyword.b\n");
        assert_eq!(
            not_the_target.failures, 3,
            "a column past the end reused the line it was written under"
        );

        // An empty line has nothing but overflow, and every column of the
        // assertion is still asked.
        let empty = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\n\n//  ^^^ keyword.a\n");
        assert_eq!(empty.assertions, 3);
        assert_eq!(empty.failures, 3, "an empty target line skipped its assertion");
    }

    /// The header says which definition and which comment token, and a
    /// modifier means the file is not a scope test at all.
    #[test]
    fn the_header_says_what_kind_of_file_this_is() {
        let one = header("// SYNTAX TEST \"Packages/Tiny/Tiny.sublime-syntax\"").expect("read");
        assert_eq!(one.token, "//");
        assert_eq!(one.syntax, "Packages/Tiny/Tiny.sublime-syntax");
        assert!(one.close.is_none());

        // A closing comment token, and — this used to assert the opposite — a
        // tail of *words* is one too. Sublime Text was asked directly
        // (`tools/sublime-oracle/`): a `dotnet run` tail strips `dotnet run`
        // from an assertion's selector exactly as `-->` does, and the whole tail
        // is one token rather than its first word. The old belief cost D and
        // Clojure a failing assertion each, on files ST passes.
        let two = header("<!-- SYNTAX TEST \"Tiny.sublime-syntax\" -->").expect("read");
        assert_eq!((two.token, two.close), ("<!--", Some("-->")));
        let three = header("#! SYNTAX TEST \"Tiny.sublime-syntax\" dotnet run").expect("read");
        assert_eq!(three.close, Some("dotnet run"), "the whole tail is the token");
        let four = header("#! SYNTAX TEST \"Tiny.sublime-syntax\" clojure").expect("read");
        assert_eq!(four.close, Some("clojure"));
        // No space needed before SYNTAX TEST — MultiMarkdown writes `T:`.
        assert_eq!(header("T:SYNTAX TEST \"x\"").expect("read").token, "T:");

        // `reindent` and friends are a different kind of test entirely.
        assert!(header("// SYNTAX TEST reindent \"x.sublime-syntax\"").is_none());
        assert!(header("nothing here").is_none());
    }

    /// A `^^^` run tests the columns above it, wherever the comment token
    /// sits — literally above, which is why upstream's files line the carets
    /// up by eye and why the first columns of a line can only be reached with
    /// `<-`.
    #[test]
    fn carets_test_the_columns_above_them() {
        // `aaaabbbb`: a at 0-3, b at 4-7. `//` covers 0-1, so these carets are
        // at 2 and 3.
        let passing = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\naaaabbbb\n//^^ keyword.a\n",
        );
        assert_eq!((passing.assertions, passing.failures), (2, 0));

        // The same columns, asserted to be the other scope.
        let failing = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\naaaabbbb\n//^^ keyword.b\n",
        );
        assert_eq!((failing.assertions, failing.failures), (2, 2));

        // Four spaces after the token puts these at 6 and 7.
        let further = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\naaaabbbb\n//    ^^ keyword.b\n",
        );
        assert_eq!((further.assertions, further.failures), (2, 0));

        // Indented, which is how upstream writes them inside a block: two
        // spaces, then the token at 2-3, so these are at 4 and 5.
        let indented = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\n  aabb\n  //^^ keyword.b\n",
        );
        assert_eq!((indented.assertions, indented.failures), (2, 0));
    }

    /// `<-` is about the column the comment token itself starts at.
    #[test]
    fn the_arrow_tests_the_column_the_token_starts_at() {
        let passing = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\nab\n// <- keyword.a\n");
        assert_eq!((passing.assertions, passing.failures), (1, 0));
        let failing = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\nab\n// <- keyword.b\n");
        assert_eq!(failing.failures, 1);
    }

    /// A selector is several scopes, and `-` excludes — written with or
    /// without a space, which is why the selector is parsed with one in front.
    #[test]
    fn a_selector_can_exclude() {
        let spaced = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\nab\n// <- keyword.a - keyword.b\n",
        );
        assert_eq!(spaced.failures, 0);
        let tight = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\nab\n// <- -keyword.b\n");
        assert_eq!(tight.failures, 0, "`-keyword.b` is an exclusion too");
        let wrong = outcome("// SYNTAX TEST \"Tiny.sublime-syntax\"\nab\n// <- -keyword.a\n");
        assert_eq!(wrong.failures, 1);
    }

    /// `@` is a **symbol assertion**: its line is not source, it is not a
    /// scope question, and it is counted as one this harness did not ask.
    ///
    /// Asked of Sublime Text rather than guessed at, which is what the
    /// previous reading of it ("a label for a column range") was.
    /// `probes/at_marker_kind.probe` is one `@@@@ definition` over a line ST
    /// has no symbol for, and ST runs **one** assertion and fails it with
    /// "symbol `aaaa` (global-definition) does not exist here";
    /// `at_marker_right_scope.probe` puts a perfectly good scope selector
    /// there and ST rejects the *file* — "unknown symbol specifier
    /// `keyword.foo.bar`, expected one of `none`, `local-definition`,
    /// `global-definition`, `definition` or `reference`". So it is not a scope
    /// assertion in any reading. `at_marker_source.probe` shows the other
    /// half: two assertions, and the `^^^^` under the `@` line matched the
    /// source line above it, so the `@` line is not source either.
    ///
    /// There is no symbol index here to answer it with, so what this can do is
    /// count it — upstream's #647, and the difference between a question that
    /// passed and a question nobody asked.
    #[test]
    fn a_symbol_assertion_is_counted_and_not_asked() {
        let seen = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\naaaa\n// @@@ definition\n//^^ keyword.a\n",
        );
        assert_eq!(
            (seen.assertions, seen.failures),
            (2, 0),
            "the caret line was measured against the `@` line, not `aaaa`"
        );
        assert_eq!(seen.symbol, 3, "the three `@` columns were not counted");
        // And a `@` that is part of the language is not a marker: `#@var` in
        // Ruby, `// @param` in JSDoc. The rule is what follows it.
        assert!(
            assertion(
                &header("// SYNTAX TEST \"x\"").unwrap(),
                "// @param the thing"
            )
            .is_none()
        );
    }

    /// `>` is not a marker at all, and a line carrying one is **source**.
    ///
    /// It was here as the other half of the same guess — "a reference back to
    /// a label" — and ST says otherwise twice over.
    /// `probes/gt_marker_right_scope.probe` is a `>>>>` line and a scope that
    /// would match: ST runs **zero** assertions on the file.
    /// `gt_marker_source.probe` puts a `^^^^` line under it, and ST measures
    /// that against the `>>>>` line — `actual: source.probe
    /// comment.line.probe` — so the line is source. `gt_marker_after_at.probe`
    /// closes the last door: a `>>>>` directly after an `@` line, where a
    /// label reference would have had something to refer to, behaves exactly
    /// the same.
    ///
    /// Markdown is why this matters at all, and it is already handled by the
    /// rule that nothing may precede the token: its assertions live in a
    /// blockquote, so a `>` sits in front of every `|`.
    #[test]
    fn a_greater_than_marker_is_a_line_of_source() {
        let head = header("// SYNTAX TEST \"x\"").expect("read");
        assert!(assertion(&head, "// >>> keyword.a").is_none());
        // So the carets below it are about *that* line — columns 2 and 3 of
        // `// >>> keyword.a`, which are the comment token itself and not
        // `keyword.a`, and there is no comment scope in `Tiny`.
        let seen = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\naaaa\n// >>> keyword.a\n//^^ keyword.a\n",
        );
        assert_eq!(
            (seen.assertions, seen.failures),
            (2, 2),
            "{seen:?} — the `>` line was treated as an assertion line again"
        );
        assert_eq!(seen.symbol, 0);
    }

    /// A line with code before the comment token is source and *nothing else*:
    /// the testtoken on it is a coincidence, not an assertion.
    ///
    /// This used to read the other way — that such a line is both — and Sublime
    /// Text says otherwise. `probes/prefixed_assertion.probe` is two assertion
    /// lines behind a `b `, and `run_syntax_test` runs **zero** assertions on
    /// it: not one that fails, none at all. That is upstream's #674, and
    /// reading it the old way did both of the things #674 says it does —
    /// invented failures, and pinned the next real assertion to the wrong
    /// line. Markdown is where it showed: its assertions sit inside a
    /// blockquote, so every one of them has a `>` in front of the `|`, and 17
    /// failures were assertions being measured against the assertion above
    /// them. ShellScript had 5 more, and ASP's last 18 were all of them.
    #[test]
    fn code_before_the_token_makes_the_line_source_and_not_an_assertion() {
        // Line 3 has a testtoken and is not an assertion, so line 4's carets
        // are about *line 3* — columns 2 and 3 of `bbbb // <- keyword.a`.
        let seen = outcome(
            "// SYNTAX TEST \"Tiny.sublime-syntax\"\naaaaaaaa\nbbbb // <- keyword.a\n//^^ keyword.b\n",
        );
        assert_eq!(
            (seen.assertions, seen.failures),
            (2, 0),
            "{seen:?} — the `<-` on the source line was counted, or the carets \
             were measured against `aaaaaaaa`"
        );
        // And nothing on that line is read as an assertion, whichever marker
        // it carries.
        let head = header("// SYNTAX TEST \"x\"").expect("read");
        assert!(assertion(&head, "bbbb // <- keyword.a").is_none());
        assert!(assertion(&head, "bbbb //^^ keyword.a").is_none());
        // Whitespace before it is still an assertion: that is how upstream
        // writes them inside an indented block.
        assert!(assertion(&head, "    //^^ keyword.a").is_some());
    }

    /// The scope stack this harness keeps is the *consumer's* copy, and the
    /// ops it is fed can ask for more than it has. Two of the three ways that
    /// happens are silent in `ScopeStack::apply` — which is the whole reason
    /// `faithful` exists, and why `let _ = stack.apply(op)` was hiding the
    /// difference between a parser bug and a definition that colours badly.
    #[test]
    fn an_op_the_stack_cannot_carry_out_is_not_swallowed() {
        let one = Scope::new("keyword.a").expect("a scope");

        // A pop with nothing under it. `Vec::pop` on an empty `Vec` is not an
        // error, so `apply` returns `Ok` and the stack quietly stays empty:
        // nothing but this check notices.
        let mut stack = ScopeStack::new();
        assert!(stack.apply(&ScopeStackOp::Pop(1)).is_ok(), "apply is happy");
        assert_eq!(
            faithful(&mut stack, &ScopeStackOp::Pop(1)),
            Err("pop of 1 with 0 on the stack".to_string())
        );

        // Deeper than the stack, which is the shape of upstream's #660 / #665:
        // a `pop: N` reaching past the frames it meant.
        let mut stack = ScopeStack::new();
        assert_eq!(faithful(&mut stack, &ScopeStackOp::Push(one)), Ok(()));
        assert_eq!(
            faithful(&mut stack, &ScopeStackOp::Pop(3)),
            Err("pop of 3 with 1 on the stack".to_string())
        );
        // And it was applied anyway: a run behaves as it did, it is only
        // counted now.
        assert_eq!(stack.len(), 0);

        // A clear of more than is there is clamped on purpose upstream, so it
        // is silent too.
        let mut stack = ScopeStack::new();
        assert_eq!(faithful(&mut stack, &ScopeStackOp::Push(one)), Ok(()));
        assert_eq!(
            faithful(&mut stack, &ScopeStackOp::Clear(ClearAmount::TopN(2))),
            Err("clear of 2 with 1 on the stack".to_string())
        );

        // The one `apply` does report, so its message is upstream's.
        let mut stack = ScopeStack::new();
        assert_eq!(
            faithful(&mut stack, &ScopeStackOp::Restore),
            Err("Tried to restore cleared scopes, but none were cleared".to_string())
        );

        // And the ordinary case says nothing.
        let mut stack = ScopeStack::new();
        assert_eq!(faithful(&mut stack, &ScopeStackOp::Push(one)), Ok(()));
        assert_eq!(faithful(&mut stack, &ScopeStackOp::Pop(1)), Ok(()));
        assert_eq!(faithful(&mut stack, &ScopeStackOp::Clear(ClearAmount::All)), Ok(()));
        assert_eq!(faithful(&mut stack, &ScopeStackOp::Restore), Ok(()));
    }

    /// A divergence is carried out of the file with the line it happened on,
    /// because the failures after it are measured against the wrong scopes and
    /// somebody reading the ranking has to be told which file to distrust.
    #[test]
    fn a_divergence_names_the_line_it_happened_on() {
        // `columns` is where the ops of a tested line are applied, and it
        // hands back what it could not do rather than dropping it.
        let mut stack = ScopeStack::new();
        let (seen, lost) = columns(&[(0, ScopeStackOp::Pop(2))], "ab\n", &mut stack);
        assert_eq!(lost, vec!["pop of 2 with 0 on the stack".to_string()]);
        assert_eq!(seen.len(), 3, "the line is still measured, newline and all");

        let mut stack = ScopeStack::new();
        let (_, none) = columns(&[], "ab\n", &mut stack);
        assert!(none.is_empty());
    }

    impl std::fmt::Debug for FileOutcome {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{} of {} failed", self.failures, self.assertions)
        }
    }
}

