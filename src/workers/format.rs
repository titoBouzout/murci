//! Laying out a whole document, with the formatter the project itself uses.
//!
//! Three rules it keeps:
//!
//! * **stdin and stdout are drained at the same time.** Past a pipe buffer the
//!   child stops reading until somebody reads what it wrote. A thread each, and
//!   this one waits.
//! * **There is a budget.** A formatter that will not finish is killed and the
//!   file is written exactly as it is on the screen. A save is never lost to
//!   one.
//! * **The line ending is the document's.** Formatters emit `\n`; the rope
//!   holds whatever the file had, and `SetLineEnding` is a command the user
//!   has. Re-encoding before the diff is what stops a CRLF file coming back as
//!   one edit per line and being silently converted.
//!
//! And what comes back is not text but *edits*: the diff is here, on this
//! thread, so the UI thread never walks the document. Carets ride those edits
//! like any other (`follow_edits`), which is what makes formatting keep the
//! place the user was typing in rather than putting the caret back where its
//! offset used to be.

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::state::progress::{Ended, Work};
use crate::workers::program::{executable_in, on_path, ENDINGS};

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
        let cancel = Arc::new(AtomicBool::new(false));
        let name = job.path.file_name().unwrap_or_default().to_string_lossy();
        let task = Work::new(format!("Formatting {name}")).stopped_at(&cancel).start(&actions);
        let laid = perform(&job, &cancel);
        task.finish(match &laid {
            Laid::Failed(_) if cancel.load(Ordering::Relaxed) => Ended::Stopped,
            Laid::Failed(why) => Ended::Failed(why.clone()),
            _ => Ended::Done,
        });
        let _ = actions.send(Action::LaidOut { request, laid });
    });
}

/// Find what really changes in runs a language server rewrote whole, on a
/// thread of its own. Several answer with all of the file, and a caret in it
/// has nowhere to stay.
pub fn narrow(actions: &Sender<Action>, request: u64, text: ropey::Rope, runs: Vec<(usize, usize, String)>) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let _task = Work::new("Comparing the formatted text").passing().start(&actions);
        let _ = actions.send(Action::LaidOut { request, laid: narrowed(&text, &runs) });
    });
}

fn narrowed(text: &ropey::Rope, runs: &[(usize, usize, String)]) -> Laid {
    let edits: Vec<Splice> = runs
        .iter()
        .flat_map(|(from, to, new)| {
            let within = splices(&text.slice(*from..*to).to_string(), new);
            within.into_iter().map(move |edit| Splice { start: from + edit.start, end: from + edit.end, ..edit })
        })
        .collect();
    match edits.is_empty() {
        true => Laid::Unchanged,
        false => Laid::Edits(edits),
    }
}

fn perform(job: &Job, cancel: &AtomicBool) -> Laid {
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
        if stands_aside(formatter, job, dir, cancel) {
            continue;
        }
        let words: Vec<String> = formatter.command.iter().map(|w| expand(w, job)).collect();
        let (program, args) = words.split_first().expect("checked not empty");
        let Some(program) = resolve(program, dir) else {
            missing = Some(formatter.name.clone());
            continue;
        };
        let before = job.text.to_string();
        return match pipe(&program, args, dir, &before, job.timeout_ms, cancel) {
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
    cancel: &AtomicBool,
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
    pipe(&program, args, dir, "", job.timeout_ms, cancel).is_ok()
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
        && let Some(home) = crate::state::paths::home()
    {
        let path = home.join(rest);
        return path.is_file().then_some(path);
    }
    if program.contains('/') || program.contains('\\') {
        let path = std::path::PathBuf::from(program);
        return path.is_file().then_some(path);
    }
    let mut dir = Some(from);
    while let Some(here) = dir {
        let bin = here.join("node_modules").join(".bin");
        if let Some(path) = executable_in(&bin, program, ENDINGS) {
            return Some(path);
        }
        dir = here.parent();
    }
    // The path and not the name: the child has a folder of its own to run in,
    // and "not installed" is told apart from "ran and failed".
    on_path(program)
}

/// The substitutions, anywhere inside a word — so `--assume-filename={file}`
/// is one argument and not two.
fn expand(word: &str, job: &Job) -> String {
    if !word.contains('{') {
        return word.to_string();
    }
    let dir = job.path.parent().unwrap_or(std::path::Path::new("."));
    let word = match word.contains("{edition}") {
        true => word.replace("{edition}", &edition(dir)),
        false => word.to_string(),
    };
    word.replace("{file}", &job.path.to_string_lossy())
        .replace("{dir}", &dir.to_string_lossy())
        .replace("{tabs}", if job.tabs { "true" } else { "false" })
        .replace("{tab_width}", &job.tab_width.to_string())
}

/// The edition a Rust file in no package is read as: the newest there is.
const NEWEST_EDITION: &str = "2024";

/// The Rust edition of a file in this folder, as `cargo fmt` finds it: the
/// package's own, or its workspace's. Outside a package, what a `rustfmt.toml` says.
fn edition(dir: &std::path::Path) -> String {
    let above = |name: &'static str| dir.ancestors().filter_map(move |here| std::fs::read_to_string(here.join(name)).ok());
    let mut inherited = false;
    for manifest in above("Cargo.toml") {
        if !inherited && has_table(&manifest, "package") {
            match toml_entry(&manifest, "package", "edition") {
                Some(said) if !said.starts_with('{') => return unquoted(said),
                None if toml_entry(&manifest, "package", "edition.workspace").is_none() => return "2015".to_string(),
                _ => inherited = true,
            }
        }
        if inherited && let Some(said) = toml_entry(&manifest, "workspace.package", "edition") {
            return unquoted(said);
        }
    }
    above("rustfmt.toml")
        .chain(above(".rustfmt.toml"))
        .find_map(|config| toml_entry(&config, "", "edition").map(unquoted))
        .unwrap_or_else(|| NEWEST_EDITION.to_string())
}

/// The table a line of TOML opens, if it is one that does.
fn table_of(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.split(']').next().map(str::trim)
}

fn has_table(toml: &str, table: &str) -> bool {
    toml.lines().any(|line| table_of(line) == Some(table))
}

/// What one entry of a table is set to, as written, when it is on one line;
/// the empty name is the entries above every table.
fn toml_entry<'a>(toml: &'a str, table: &str, entry: &str) -> Option<&'a str> {
    let mut within = "";
    toml.lines().find_map(|line| {
        if let Some(opened) = table_of(line) {
            within = opened;
            return None;
        }
        let (name, value) = line.split_once('=')?;
        (within == table && name.trim() == entry).then(|| value.split('#').next().unwrap_or(value).trim())
    })
}

fn unquoted(value: &str) -> String {
    value.trim_matches(['"', '\'']).to_string()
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
    cancel: &AtomicBool,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("stopped".to_string());
    }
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
                let stopped = cancel.load(Ordering::Relaxed);
                if stopped || std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    if stopped {
                        return Err("stopped".to_string());
                    }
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

/// How long the diff of a formatted file may look for the shortest answer.
/// Past it the rest is one replacement, which is right and only moves carets.
const DIFF_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

/// The changed runs, as replacements in character offsets into `before`.
///
/// Lines, not characters: a formatter moves lines about, and a character diff
/// of two thousand lines would find its own imaginative way to say so. The
/// common start and end come off first — which is most of a file, most of the
/// time — and what is left is diffed.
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

    // Anchored on the lines that are in both once, which is most of a file:
    // near the length of it, where the shortest answer costs the length times
    // the lines that changed.
    let ops = similar::capture_diff_slices_deadline(
        similar::Algorithm::Patience,
        old_mid,
        new_mid,
        Some(std::time::Instant::now() + DIFF_BUDGET),
    );

    let mut out: Vec<Splice> = Vec::new();
    let mut offset = start;
    for op in ops {
        let (was, now) = (&old_mid[op.old_range()], &new_mid[op.new_range()]);
        if op.tag() == similar::DiffTag::Equal {
            offset += at(was, was.len());
            continue;
        }
        // As many lines as before are those lines, each changed: a caret in one
        // of them stays in it.
        let pairs: Vec<(String, String)> = match was.len() == now.len() {
            true => was.iter().zip(now).map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            false => vec![(was.concat(), now.concat())],
        };
        for (removed, text) in pairs {
            let width = removed.chars().count();
            out.push(trimmed(offset, removed, text));
            offset += width;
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing here is called off.
    static GOING: AtomicBool = AtomicBool::new(false);

    /// Called off, it is over long before its budget is.
    #[cfg(unix)]
    #[test]
    fn a_formatter_is_called_off() {
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            flag.store(true, Ordering::Relaxed);
        });
        let begun = std::time::Instant::now();
        let out = pipe(std::path::Path::new("/bin/sh"), &["-c".into(), "exec sleep 60".into()], std::path::Path::new("/"), "", 60_000, &cancel);
        assert_eq!(out.unwrap_err(), "stopped");
        assert!(begun.elapsed() < std::time::Duration::from_secs(20));
    }

    /// All of a file sent back is only what changed in it.
    #[test]
    fn a_file_rewritten_whole_is_narrowed_to_what_changed() {
        let text = ropey::Rope::from_str("# é\na=1\nb = 2\nc=3\n");
        let spaced = |at| Splice { start: at, end: at + 1, text: " = ".into() };
        let Laid::Edits(edits) = narrowed(&text, &[(4, 18, "a = 1\nb = 2\nc = 3\n".into())]) else { panic!("it changed") };
        assert_eq!(edits, [spaced(5), spaced(15)]);
        assert!(matches!(narrowed(&text, &[(0, 18, text.to_string())]), Laid::Unchanged));
    }

    /// A program left running behind the formatter holds its output open. The
    /// budget is over that as well.
    #[cfg(unix)]
    #[test]
    fn the_budget_covers_what_a_formatter_leaves_behind() {
        let began = std::time::Instant::now();
        let sh = on_path("sh").unwrap();
        let args = ["-c".to_string(), "cat; sleep 20 &".to_string()];
        assert!(pipe(&sh, &args, std::path::Path::new("/"), "x", 300, &GOING).is_err());
        assert!(began.elapsed() < std::time::Duration::from_secs(10));
        let args = ["-c".to_string(), "cat".to_string()];
        assert_eq!(pipe(&sh, &args, std::path::Path::new("/"), "x", 10_000, &GOING).as_deref(), Ok("x"));
    }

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

    /// Two entries for markdown: one with an opinion, that stands aside for a
    /// project that has its own, and the plain one behind it.
    fn opinionated() -> crate::user::format::Format {
        let words = |args: &[&str]| args.iter().map(|a| (*a).to_string()).collect::<Vec<String>>();
        let entry = |name: &str| crate::user::format::Formatter {
            name: name.into(),
            extensions: words(&["md"]),
            ..Default::default()
        };
        crate::user::format::Format {
            formatters: vec![
                crate::user::format::Formatter {
                    unless: words(&[".prettierrc"]),
                    unless_run: words(&["prettier", "--find-config-path", "{file}"]),
                    ..entry("wraps")
                },
                entry("plain"),
            ],
            ..Default::default()
        }
    }

    /// The whole point of `unless`, end to end: a markdown file in a project
    /// with no config gets the entry with an opinion, and the same file under a
    /// `.prettierrc` gets the plain one behind it.
    #[test]
    fn an_entry_stands_aside_for_a_project_that_has_said() {
        let root = crate::testing::temp_path("format-unless");
        let plain = root.join("plain");
        let configured = root.join("configured");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(&configured).unwrap();
        std::fs::write(configured.join(".prettierrc"), "{}").unwrap();

        let config = opinionated();
        let chosen = |dir: &std::path::Path| -> String {
            let path = dir.join("notes.md");
            config
                .candidates(&path, Some("Markdown"))
                .into_iter()
                .find(|f| answers_here(f, dir))
                .map(|f| f.name.clone())
                .unwrap_or_default()
        };
        assert_eq!(chosen(&plain), "wraps");
        assert_eq!(chosen(&configured), "plain");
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

        let config = opinionated();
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
                .find(|f| answers_here(f, dir) && !stands_aside(f, &job, dir, &GOING))
                .map(|f| f.name.clone())
                .unwrap_or_default()
        };
        assert_eq!(chosen(&plain), "wraps", "nothing was said here");
        assert_eq!(chosen(&inside), "plain", "the project said it in package.json");
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The edition is the package's, its workspace's where it says so, and
    /// what cargo takes a package that says nothing for.
    #[test]
    fn a_rust_file_is_laid_out_in_its_packages_edition() {
        let root = crate::testing::temp_path("format-edition");
        let write = |file: &str, text: &str| {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
        };
        write("ws/Cargo.toml", "[workspace]\nmembers = [\"a\"]\n[workspace.package]\nedition = \"2021\"\n");
        write("ws/own/Cargo.toml", "[package]\nname = \"own\"\nedition = \"2018\" # old\n");
        write("ws/dotted/Cargo.toml", "[package]\nedition.workspace = true\n");
        write("ws/inline/Cargo.toml", "[package]\nedition = { workspace = true }\n");
        write("ws/silent/Cargo.toml", "[package]\nname = \"silent\"\n[dependencies]\nedition = \"1\"\n");
        write("loose/rustfmt.toml", "edition = \"2021\"\n");
        for (folder, said) in [("ws/own/src", "2018"), ("ws/dotted/src", "2021"), ("ws/inline/src", "2021"), ("ws/silent/src", "2015"), ("loose", "2021")] {
            let dir = root.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            assert_eq!(edition(&dir), said, "{folder}");
        }

        // And the built-in entry lays out what an older edition will not parse.
        if resolve("rustfmt", std::path::Path::new("/")).is_some() {
            let path = root.join("ws/dotted/src/lib.rs");
            let job = Job {
                formatters: crate::user::format::Format::default().candidates(&path, Some("Rust")).into_iter().cloned().collect(),
                path,
                text: ropey::Rope::from_str("async   fn a() {}\n"),
                ending: "\n",
                tabs: false,
                tab_width: 4,
                timeout_ms: 30_000,
            };
            match perform(&job, &GOING) {
                Laid::Edits(edits) => assert_eq!(applied("async   fn a() {}\n", &edits), "async fn a() {}\n"),
                Laid::Failed(why) => panic!("{why}"),
                _ => panic!("nothing was laid out"),
            }
        }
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
        let ours = bin.join(format!("sh{}", crate::workers::program::ENDINGS[0]));
        std::fs::write(&ours, "").unwrap();

        assert_eq!(resolve("sh", &deep), Some(ours));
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
        let out = pipe(&program, &["a-z".into(), "A-Z".into()], &cwd, "hello\n", 5_000, &GOING).unwrap();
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
        let Laid::Edits(edits) = perform(&job, &GOING) else {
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
        let out = pipe(&program, &[], &cwd, &big, 30_000, &GOING).unwrap();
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
            &GOING,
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
            5_000,
            &GOING,
        )
        .is_err());
        let sleep = std::path::Path::new("/usr/bin/sleep");
        if sleep.is_file() {
            let started = std::time::Instant::now();
            let out = pipe(sleep, &["30".into()], &cwd, "", 250, &GOING);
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
        assert!(matches!(perform(&job, &GOING), Laid::Failed(_)), "an empty answer is refused");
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
        assert!(matches!(perform(&job, &GOING), Laid::Declined(Some(name)) if name == "ghost"));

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
        let Laid::Edits(edits) = perform(&job, &GOING) else {
            panic!("the second entry should have answered")
        };
        assert_eq!(applied("hello\n", &edits), "HELLO\n");
    }

}

