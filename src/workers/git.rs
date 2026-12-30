//! Running `git`, off the UI thread.
//!
//! One request is one thread: a `Run` is a short sequence of invocations in one
//! repository that stops at the first failure, and what it prints comes back as
//! it is printed. Nothing here decides what to run or where the answer goes —
//! `git::Op` builds the argv and `AppState` places the reply — so this file is
//! only the part that must not happen on the frame.
//!
//! Four things it is careful about:
//!
//! - **Output arrives as it is written.** A `clone` of something large, or a
//!   `log -p` over a decade, is minutes of a process that has plenty to say;
//!   holding it all until the end means a status line saying "…" and no way to
//!   tell a slow command from a stuck one. Chunks go back as `Action`s, and the
//!   tab fills the way a terminal does.
//! - **It can be stopped.** The flag is an atomic the UI thread stores into —
//!   never a lock, never a wait — and this thread notices within a tick and
//!   stops git and what it started. A `pull` against an unreachable host is otherwise the
//!   editor's business for as long as TCP feels like it.
//! - **Output is capped.** A megabyte in, the rest is drained and dropped: a
//!   rope the size of the history is a rope the editor then has to colour.
//! - **Both pipes are drained.** A child blocked writing to a full stderr never
//!   exits, so each pipe is read on a thread of its own while this one waits on
//!   the child. Progress goes to stderr and the answer to stdout, and the two
//!   interleaved are the story.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;

use crate::git::{Outcome, Run, Step};
use crate::state::action::Action;
use crate::state::diff::Base;
use crate::state::document::DocId;
use crate::state::encoding::Enc;
use crate::workers::fs::Quiet;
use crate::workers::program;

/// How much of one run's output is kept. A megabyte is around fifteen thousand
/// lines of patch — well past what is read, and small enough that colouring it
/// costs nothing anybody notices.
const MAX_BYTES: usize = 1 << 20;

/// Run a plan, reporting what it says as it says it.
///
/// Fire and forget, like every other worker here: the replies carry the request
/// id it was asked under, and the state layer drops the ones whose tab has gone.
/// `cancel` is the UI thread's one way in — set it, and this stops.
pub fn run(actions: &Sender<Action>, quiet: Quiet, req: u64, plan: Run, cancel: Arc<AtomicBool>) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git".into())
        .spawn(move || {
            let _quiet = quiet.wait();
            let budget = Arc::new(AtomicUsize::new(MAX_BYTES));
            let mut outcome = Outcome::Done;
            for step in &plan.steps {
                outcome = match step {
                    Step::Git(argv) => {
                        invoke(&plan.root, argv, &plan.op, &actions, req, &cancel, &budget)
                    }
                    Step::Ignore(rel) => {
                        let (ok, said) = ignore(&plan.root, rel);
                        say(&actions, req, &budget, &format!("{said}\n"));
                        match ok {
                            true => Outcome::Done,
                            false => Outcome::Failed,
                        }
                    }
                };
                // A plan is a sentence: `add` then `commit`, `checkout` then
                // `pull`. Carrying on past a failed step is committing what was
                // never added.
                if outcome != Outcome::Done {
                    break;
                }
            }
            let _ = actions.send(Action::GitFinished { req, outcome });
        })
        .expect("spawn git thread");
}

/// What git has staged for `path` — the index, which is what `git diff`
/// measures from — diffed against `ours`, a buffer of that file at `version`.
pub fn base_hunks(actions: &Sender<Action>, view: crate::state::tab::TabId, at: Option<(usize, usize)>, version: u64, path: PathBuf, encoding: Option<Enc>, ours: ropey::Rope) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git-base".into())
        .spawn(move || {
            let cancel = Arc::default();
            let _task = crate::state::progress::Work::new("Comparing with git").stopped_at(&cancel).start(&actions);
            let hunks = staged(&path, encoding, &cancel).map(|base| crate::state::diff::hunks(&base, &ours.to_string()));
            let _ = actions.send(Action::BaseHunks { view, at, version, hunks });
        })
        .expect("spawn git-base thread");
}

/// The lines of a buffer that are not as git has them staged, asking git for
/// that only where it is not known. A file git has nothing of has none.
pub fn compare(actions: &Sender<Action>, doc: DocId, version: u64, base: Base, path: PathBuf, encoding: Option<Enc>, ours: ropey::Rope) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git-compare".into())
        .spawn(move || {
            let base = match base {
                Base::Known(base) => Some(base),
                Base::Ask => {
                    let cancel = Arc::default();
                    let _task = crate::state::progress::Work::new("Comparing with git").passing().stopped_at(&cancel).start(&actions);
                    staged(&path, encoding, &cancel).ok().map(Arc::from)
                }
            };
            let changed = base.as_deref().map(|base| crate::state::diff::changed(base, &ours)).unwrap_or_default();
            let _ = actions.send(Action::GitCompared { doc, path, version, base, changed });
        })
        .expect("spawn git-compare thread");
}

/// Stage the changes of a buffer that touch any of `at` and no other, whether
/// or not they are saved, and say how many they were.
pub fn stage_hunks(actions: &Sender<Action>, quiet: Quiet, doc: DocId, at: Vec<(usize, usize)>, path: PathBuf, encoding: Option<Enc>, ours: ropey::Rope) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git-stage".into())
        .spawn(move || {
            let _quiet = quiet.wait();
            let cancel = Arc::default();
            let mut task = crate::state::progress::Work::new("Staging a change").stopped_at(&cancel).start(&actions);
            let staged = stage(&path, encoding, &ours.to_string(), &at, &cancel);
            match &staged {
                Err(_) if cancel.load(Ordering::Relaxed) => task.finish(crate::state::progress::Ended::Stopped),
                Err(why) => task.fail(format!("Not staged: {why}")),
                Ok(_) => {}
            }
            let _ = actions.send(Action::HunksStaged { doc, count: staged.unwrap_or(0) });
        })
        .expect("spawn git-stage thread");
}

/// One at a time: each reads what is staged and writes it whole.
static STAGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn stage(path: &std::path::Path, encoding: Option<Enc>, ours: &str, at: &[(usize, usize)], cancel: &AtomicBool) -> Result<usize, String> {
    let _one = STAGING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let base = staged(path, encoding, cancel)?;
    let hunks = crate::state::diff::hunks(&base, ours);
    let is_kept = |hunk: &crate::state::diff::Hunk| at.iter().any(|&(from, to)| crate::state::diff::touching(std::slice::from_ref(hunk), from, to).next().is_some());
    let count = hunks.iter().filter(|hunk| is_kept(hunk)).count();
    if count == 0 {
        return Ok(0);
    }
    let text = crate::state::diff::with_only(ours, &hunks, is_kept);
    let bytes = match encoding {
        Some(encoding) => crate::state::encoding::encode(&text, encoding).map_err(|c| format!("`{c}` cannot be written in the encoding of the file"))?,
        None => text.into_bytes(),
    };
    let (root, rel) = in_repository(path)?;
    let listed = answer(&root, &["--literal-pathspecs", "ls-files", "--stage", "-z", "--", &rel], None)?;
    let mode = listed.split(' ').next().filter(|mode| !mode.is_empty()).ok_or("git does not track it")?;
    // The index is not touched until the last of these.
    if cancel.load(Ordering::Relaxed) {
        return Err("stopped".into());
    }
    // Through the filters a `git add` of the file goes through.
    let blob = answer(&root, &["hash-object", "-w", "--stdin", "--path", &rel], Some(bytes))?;
    answer(&root, &["update-index", "--cacheinfo", &format!("{mode},{},{rel}", blob.trim())], None)?;
    Ok(count)
}

/// The repository a file is in, and its name there as git spells it.
fn in_repository(path: &std::path::Path) -> Result<(PathBuf, String), String> {
    let root = crate::git::root_of(path).ok_or("not in a git repository")?;
    let rel = path.strip_prefix(&root).map_err(|_| "not in its repository")?;
    let rel: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    Ok((root, rel.join("/")))
}

/// What a short git command says, given `input` to read.
fn answer(root: &std::path::Path, argv: &[&str], input: Option<Vec<u8>>) -> Result<String, String> {
    let failed = |err: std::io::Error| format!("git: {err}");
    let mut git = command(root).map_err(failed)?;
    git.args(argv).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = git.spawn().map_err(failed)?;
    // Read whole by the only one given any before it prints a word.
    let given = match (input, child.stdin.take()) {
        (Some(input), Some(mut stdin)) => std::io::Write::write_all(&mut stdin, &input),
        _ => Ok(()),
    };
    // One that closes its input has a reason, which is what is to be said.
    let out = child.wait_with_output().map_err(failed)?;
    match out.status.success() {
        true => given.map(|()| String::from_utf8_lossy(&out.stdout).into_owned()).map_err(failed),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

/// The index's copy of a file as a checkout would write it, line endings and
/// all, or why there is none.
///
/// Those filters are programs, and may fetch the file from somewhere.
fn staged(path: &std::path::Path, encoding: Option<Enc>, cancel: &AtomicBool) -> Result<String, String> {
    let (root, rel) = in_repository(path)?;
    let out = command(&root)
        .and_then(|mut git| output(git.args(["cat-file", "--filters", &format!(":{rel}")]), cancel))
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => "git is not installed, or not on the PATH".to_string(),
            _ => format!("git: {err}"),
        })?
        .ok_or("stopped")?;
    match out.status.success() {
        true => Ok(match encoding {
            Some(encoding) => crate::state::encoding::decode(&out.stdout, encoding),
            None => crate::state::encoding::detect(out.stdout).0,
        }),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
    }
}

/// Ask a repository what branches it has, for the list the user picks from.
///
/// Its own request rather than a step of a plan: the answer is not output to
/// read, it is the rows of a palette, and the operation it belongs to has not
/// been decided on yet. Short enough that it is read whole and never streamed.
pub fn branches(actions: &Sender<Action>, req: u64, root: PathBuf, remotes: bool) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git-branches".into())
        .spawn(move || {
            let mut argv = vec!["branch".to_string(), "--no-color".to_string()];
            if remotes {
                argv.push("--all".into());
            }
            let out = command(&root).and_then(|mut git| git.args(&argv).output());
            let (ok, text) = match out {
                Ok(out) => {
                    let text = match out.status.success() {
                        true => String::from_utf8_lossy(&out.stdout).into_owned(),
                        false => String::from_utf8_lossy(&out.stderr).into_owned(),
                    };
                    (out.status.success(), text)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    (false, "git is not installed, or not on the PATH".into())
                }
                Err(err) => (false, format!("git: {err}")),
            };
            let branches = match ok {
                true => crate::git::parse_branches(&text),
                false => Vec::new(),
            };
            let _ = actions.send(Action::GitBranchesListed {
                req,
                branches,
                ok,
                detail: text.trim().to_string(),
            });
        })
        .expect("spawn git-branches thread");
}

/// How the files a menu was opened on stand, all of their repositories as one:
/// clean where each is, and so with the rest. Nothing is said when git cannot
/// tell, or is stopped.
pub fn standing(actions: &Sender<Action>, request: u64, repos: Vec<crate::git::Repo>, cancel: Arc<AtomicBool>) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git-standing".into())
        .spawn(move || {
            let _task = crate::state::progress::Work::new("Asking git for the menu").passing().stopped_at(&cancel).start(&actions);
            let each: Option<Vec<_>> = repos.iter().map(|repo| stands(repo, &cancel)).collect();
            let Some(each) = each else { return };
            let standing = crate::git::Standing {
                is_clean: each.iter().all(|one| one.is_clean),
                is_untracked: each.iter().all(|one| one.is_untracked),
                is_unborn: each.iter().all(|one| one.is_unborn),
            };
            let _ = actions.send(Action::MenuStanding { request, standing });
        })
        .expect("spawn git-standing thread");
}

/// All a short run of git says, and how it ended. `None` when it was stopped.
fn output(git: &mut Command, cancel: &AtomicBool) -> std::io::Result<Option<std::process::Output>> {
    let mut child = program::Running::start(git.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()))?;
    let pipes = [
        child.stdout.take().map(|out| Box::new(out) as Box<dyn Read + Send>),
        child.stderr.take().map(|err| Box::new(err) as Box<dyn Read + Send>),
    ];
    let readers = pipes.into_iter().flatten().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut said = Vec::new();
            pipe.read_to_end(&mut said).map(|_| said)
        })
    });
    let readers = readers.collect();
    let status = program::wait(&mut child, cancel)?;
    // Not waited for once stopped: something it started may hold the pipes.
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let Some(said) = program::read_out(readers, cancel) else {
        return match cancel.load(Ordering::Relaxed) {
            true => Ok(None),
            false => Err(std::io::Error::other("something it left running holds its output")),
        };
    };
    let mut said = said.into_iter();
    let mut next = || said.next().unwrap_or_else(|| Ok(Vec::new()));
    Ok(Some(std::process::Output { status, stdout: next()?, stderr: next()? }))
}

fn stands(repo: &crate::git::Repo, cancel: &AtomicBool) -> Option<crate::git::Standing> {
    let ask = |args: &[&str]| -> Option<String> {
        let mut git = command(&repo.root).ok()?;
        git.env("GIT_LITERAL_PATHSPECS", "1").args(args);
        let out = output(&mut git, cancel).ok()?.filter(|out| out.status.success())?;
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut args = vec!["status", "--porcelain", "-z", "--branch", "--untracked-files=normal", "--"];
    args.extend(repo.rel.iter().map(String::as_str));
    let mut standing = crate::git::parse_standing(repo, &ask(&args)?);
    // A merge is finished by a commit, whether or not it changed anything.
    standing.is_clean = standing.is_clean && ask(&["rev-parse", "--quiet", "--verify", "MERGE_HEAD"]).is_none();
    Some(standing)
}

/// `git`, as it is always run: nothing here may wait on a person, take a lock
/// it does not need, or write a name with an accent in it as a string of
/// escapes, which is a name nothing could be opened by. Nor may the user's own
/// configuration colour what lands in a buffer, or rename the sides of a patch.
fn command(root: &std::path::Path) -> std::io::Result<Command> {
    let mut command = program::git()?;
    command
        .args(
            [
                "core.quotePath=false",
                "color.ui=false",
                "color.status=false",
                "color.diff=false",
                "color.branch=false",
                "diff.mnemonicPrefix=false",
                "diff.noprefix=false",
            ]
            .into_iter()
            .flat_map(|setting| ["-c", setting]),
        )
        .current_dir(root)
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    Ok(command)
}

/// One `git` invocation in a directory, streaming what it says.
fn invoke(
    root: &std::path::Path,
    argv: &[String],
    op: &crate::git::Op,
    actions: &Sender<Action>,
    req: u64,
    cancel: &Arc<AtomicBool>,
    budget: &Arc<AtomicUsize>,
) -> Outcome {
    let started = command(root).and_then(|mut git| {
        // What was picked is a file, not a pattern: one named `*.rs` must not
        // revert the others. Unless the user's own words in `git.json` say
        // otherwise, with the magic that starts a pathspec with a colon.
        if !argv.iter().any(|arg| arg.starts_with(':')) {
            git.env("GIT_LITERAL_PATHSPECS", "1");
        }
        program::Running::start(git.args(argv).stdout(Stdio::piped()).stderr(Stdio::piped()))
    });
    let mut child = match started {
        Ok(child) => child,
        Err(err) => {
            let said = match err.kind() == std::io::ErrorKind::NotFound {
                true => "git is not installed, or not on the PATH".to_string(),
                false => format!("git: {err}"),
            };
            say(actions, req, budget, &said);
            return Outcome::Failed;
        }
    };

    // One reader per pipe: whichever fills first, neither can block the child
    // into never exiting, and this thread stays free to watch for a cancel.
    let readers: Vec<_> = [
        child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
        child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|mut stream| {
        let actions = actions.clone();
        let budget = Arc::clone(budget);
        std::thread::spawn(move || stream_out(&mut stream, &actions, req, &budget))
    })
    .collect();

    let status = program::wait(&mut child, cancel);
    // Not waited for: something git started may still hold the pipes, and
    // would hold up the answer to Cancel for as long as it runs.
    if cancel.load(Ordering::Relaxed) {
        return Outcome::Cancelled;
    }
    // A hook may have left something running that holds them: what git itself
    // said has been read by then.
    let _ = program::read_out(readers, cancel);
    // A non-zero exit is a failure for everything except the one command whose
    // answer *is* its exit status: `diff --no-index` says "they differ" with a
    // 1, and having found a difference is not something going wrong.
    match status {
        Ok(status) if status.success() => Outcome::Done,
        Ok(status) if op.ok_exit(status.code()) => Outcome::Done,
        _ => Outcome::Failed,
    }
}

/// Read a pipe, sending what it says on as it arrives.
///
/// Chunks rather than lines: a line is a message per line, and a patch is
/// fifteen thousand of them. A chunk is at most one read, so a megabyte of
/// output is around a hundred and thirty messages.
///
/// The remainder of a chunk that ends mid-character is carried to the next one,
/// so a name with an accent in it does not come out as two replacement marks
/// because it happened to straddle an 8 KiB boundary.
fn stream_out(
    stream: &mut (impl Read + ?Sized),
    actions: &Sender<Action>,
    req: u64,
    budget: &Arc<AtomicUsize>,
) {
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        // Read, and dropped: see `say`.
        if budget.load(Ordering::Relaxed) == 0 {
            continue;
        }
        pending.extend_from_slice(&chunk[..read]);
        let end = pending.len() - unfinished(&pending);
        if end == 0 {
            continue;
        }
        let text = String::from_utf8_lossy(&pending[..end]).into_owned();
        pending.drain(..end);
        say(actions, req, budget, &text);
    }
    if !pending.is_empty() {
        let text = String::from_utf8_lossy(&pending).into_owned();
        say(actions, req, budget, &text);
    }
}

/// How many bytes at the end are the start of a character whose rest has not
/// arrived. Bytes that are no character at all are not waited for: a patch of
/// a Latin-1 file is full of them.
fn unfinished(bytes: &[u8]) -> usize {
    let tail = &bytes[bytes.len().saturating_sub(3)..];
    let Some(lead) = tail.iter().rposition(|byte| byte & 0xC0 != 0x80) else { return 0 };
    let have = tail.len() - lead;
    let want = match tail[lead] {
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 1,
    };
    if have < want { have } else { 0 }
}

/// Send some output on, while there is any budget left for it.
///
/// Past the cap the rest is still *read* — closing the pipe early kills the
/// child with a broken pipe halfway through what it was saying, and the exit
/// status would then be about our reading rather than about the command — but
/// nothing more is sent, and the last thing that is says so.
fn say(actions: &Sender<Action>, req: u64, budget: &Arc<AtomicUsize>, text: &str) {
    let left = budget.load(Ordering::Relaxed);
    if left == 0 {
        return;
    }
    let (text, last) = match text.len() < left {
        true => (text.to_string(), false),
        false => {
            let mut end = left;
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            (
                format!("{}\n… and the rest, which is not shown\n", &text[..end]),
                true,
            )
        }
    };
    budget.store(
        match last {
            true => 0,
            false => left - text.len(),
        },
        Ordering::Relaxed,
    );
    let _ = actions.send(Action::GitOutput { req, chunk: text });
}

/// Ask git a yes-or-no question about a path: the exit status is the answer.
///
/// `check-ignore` and `ls-files --error-unmatch` both answer by exiting, and
/// both are the only thing that knows what they know — which patterns are in
/// force here (the repository's file, the ones above it, `info/exclude`, the
/// user's global one) and what is in the index. Guessing either from the text
/// of one `.gitignore` is how "ignore this" ends up writing a line that
/// changes nothing. `None` when git could not be run at all, which is not a
/// "no".
fn git_says(root: &std::path::Path, argv: &[&str]) -> Option<bool> {
    command(root)
        .ok()?
        .args(argv)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()
        .map(|status| status.success())
}

/// The line that ignores exactly this path and nothing else.
///
/// Two things a bare name gets wrong, and they are the difference between
/// ignoring what was right-clicked and ignoring things that share its name:
///
/// - **Anchored.** `build` is a pattern matching *every* `build` at every
///   depth; `/build` is the one in this repository's root. What the user
///   pointed at is one path, so the line written is about one path.
/// - **A folder says so.** A trailing slash makes the pattern match
///   directories only, which is the semantic difference between ignoring a
///   folder and ignoring a file that happens to have the same name. It also
///   lets git skip the whole subtree instead of walking it to test each file.
///
/// And the glob characters in the name are escaped, so a file genuinely called
/// `a[1].txt` is not a character class.
fn ignore_line(rel: &str, dir: bool) -> String {
    let mut line = String::with_capacity(rel.len() + 2);
    line.push('/');
    for ch in rel.chars() {
        if matches!(ch, '*' | '?' | '[' | ']' | '\\') {
            line.push('\\');
        }
        line.push(ch);
    }
    if dir {
        line.push('/');
    }
    line
}

/// Ignore what was picked, and say what that did.
///
/// Git has no command that adds a rule — the rules are a file, and this writes
/// the repository's own rather than the nearest one going up, so which file a
/// line lands in is something you can predict from the row you right-clicked.
/// What git *is* asked is the two questions only it can answer: whether the
/// path is ignored already (by any of the files in force, not just this one),
/// and whether it is tracked — because a rule about a tracked file does
/// nothing at all, and silently doing nothing is the failure worth a sentence.
/// The untracking itself is not done here: `git rm --cached` stages a deletion
/// of the user's file, and that is not what "ignore this" was asked to mean.
fn ignore(root: &std::path::Path, rel: &[String]) -> (bool, String) {
    if rel.is_empty() {
        return (false, "nothing picked to ignore".into());
    }
    let path = root.join(".gitignore");
    // Bytes: a comment in some other encoding is no reason to lose the rules.
    let mut text = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return (false, format!("{}: {err}", path.display())),
    };
    let ending: &[u8] = if text.windows(2).any(|pair| pair == b"\r\n") { b"\r\n" } else { b"\n" };
    let mut added: Vec<String> = Vec::new();
    let mut known: Vec<&String> = Vec::new();
    for entry in rel {
        // Already ignored is already done: a menu entry pressed twice, or a
        // path a pattern further up already covers, must not add a line.
        if git_says(root, &["check-ignore", "-q", "--", entry]) == Some(true) {
            known.push(entry);
            continue;
        }
        let line = ignore_line(entry, root.join(entry).is_dir());
        // The same line by hand, unanchored or not: still there, still ours
        // not to write twice.
        let there = |l: &[u8]| l.trim_ascii() == line.as_bytes() || l.trim_ascii() == entry.as_bytes();
        if text.split(|byte| *byte == b'\n').any(there) {
            known.push(entry);
            continue;
        }
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.extend_from_slice(ending);
        }
        text.extend_from_slice(line.as_bytes());
        text.extend_from_slice(ending);
        added.push(line);
    }
    if added.is_empty() {
        return (true, format!("already ignored: {}", rel.join(" ")));
    }
    if let Err(err) = crate::disk::write(&path, &text) {
        return (false, err);
    }
    // A tracked path keeps being tracked: git's ignore rules are about files it
    // is not already following, so the line just written has no effect until
    // the path leaves the index. Said, with the command that does it, rather
    // than run — staging the removal of somebody's file is a decision.
    let tracked: Vec<&String> = rel
        .iter()
        .filter(|entry| {
            git_says(root, &["ls-files", "--error-unmatch", "--", entry]) == Some(true)
        })
        .collect();
    let mut said = format!("ignored: {}", added.join(" "));
    if !known.is_empty() {
        said.push_str(&format!("\nalready ignored: {}", join(&known)));
    }
    if !tracked.is_empty() {
        said.push_str(&format!(
            "\nstill tracked, so the rule does nothing yet: {}\nto untrack, keeping the file: git rm -r --cached -- {}",
            join(&tracked),
            join(&tracked),
        ));
    }
    (true, said)
}

fn join(paths: &[&String]) -> String {
    paths.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Git's own reason, though it stopped reading what it was given.
    #[test]
    fn a_refusal_is_said_in_the_words_of_git() {
        let root = crate::testing::temp_path("refused");
        std::fs::create_dir_all(&root).unwrap();
        let said = answer(&root, &["no-such-command"], Some(vec![b'x'; 1 << 20])).unwrap_err();
        assert!(said.contains("no-such-command"), "{said}");
    }

    /// A checkout converts, so what is compared with a buffer is converted too.
    #[test]
    fn the_staged_copy_reads_as_the_file_does() {
        let root = crate::testing::temp_root().join("murci-staged");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| assert!(command(&root).unwrap().args(args).output().unwrap().status.success(), "{args:?}");
        git(&["init", "-q"]);
        std::fs::write(root.join(".gitattributes"), "crlf.txt text eol=crlf\nlatin.txt -text\n").unwrap();
        std::fs::write(root.join("crlf.txt"), "one\r\ntwo\r\n").unwrap();
        std::fs::write(root.join("latin.txt"), b"caf\xe9\n").unwrap();
        git(&["add", "."]);
        assert_eq!(staged(&root.join("crlf.txt"), None, &AtomicBool::new(false)).unwrap(), "one\r\ntwo\r\n");
        assert_eq!(staged(&root.join("latin.txt"), Some(encoding_rs::WINDOWS_1252.into()), &AtomicBool::new(false)).unwrap(), "caf\u{e9}\n");
        assert!(staged(&root.join("absent.txt"), None, &AtomicBool::new(false)).is_err());
    }

    /// A filter may fetch the file from somewhere that does not answer.
    #[cfg(unix)]
    #[test]
    fn reading_the_staged_copy_can_be_stopped() {
        let root = crate::testing::temp_path("murci-staged-slow");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| assert!(command(&root).unwrap().args(args).output().unwrap().status.success(), "{args:?}");
        git(&["init", "-q"]);
        git(&["config", "filter.slow.smudge", "sleep 30"]);
        std::fs::write(root.join(".gitattributes"), "slow.txt filter=slow\n").unwrap();
        std::fs::write(root.join("slow.txt"), "one\n").unwrap();
        git(&["add", "."]);
        let cancel = AtomicBool::new(false);
        let begun = std::time::Instant::now();
        std::thread::scope(|scope| {
            let reading = scope.spawn(|| stage(&root.join("slow.txt"), None, "two\n", &[(0, 1)], &cancel));
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert!(!reading.is_finished());
            cancel.store(true, Ordering::Relaxed);
            assert_eq!(reading.join().unwrap(), Err("stopped".into()));
        });
        assert!(begun.elapsed() < std::time::Duration::from_secs(15));
    }

    /// Whatever it is called: a Mac's git writes accents another way than its disk.
    #[test]
    fn a_new_file_of_any_name_is_not_gits() {
        let root = crate::testing::temp_path("murci-stands");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| assert!(command(&root).unwrap().args(args).output().unwrap().status.success(), "{args:?}");
        git(&["init", "-q"]);
        for name in ["plain.txt", "e\u{301}.txt", "\u{e9}t\u{e9}.txt", "a b.txt", "\u{1112}\u{1161}\u{11ab}.txt"] {
            std::fs::write(root.join(name), "").unwrap();
            let repo = crate::git::Repo { root: root.clone(), rel: vec![name.into()] };
            let stands = |repo| stands(repo, &AtomicBool::new(false)).expect("git says");
            assert_eq!(stands(&repo), crate::git::Standing { is_clean: false, is_untracked: true, is_unborn: true }, "{name}");
            git(&["add", name]);
            assert_eq!(stands(&repo), crate::git::Standing { is_clean: false, is_untracked: false, is_unborn: true }, "{name}");
        }
    }

    /// However git is set to print, a patch says which file it is about.
    #[test]
    fn a_patch_reads_the_same_under_any_configuration() {
        let root = crate::testing::temp_root().join("murci-patch");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| {
            let out = command(&root).unwrap().args(args).output().unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["init", "-q"]);
        for (name, value) in [("diff.mnemonicPrefix", "true"), ("color.ui", "always"), ("color.status", "always"), ("color.diff", "always")] {
            git(&["config", name, value]);
        }
        let names: &[&str] = match cfg!(windows) {
            true => &["plain é.txt"],
            false => &["plain é.txt", "a \"quoted\"\tname\\.txt"],
        };
        for name in names {
            std::fs::write(root.join(name), "one\n").unwrap();
            git(&["add", name]);
            std::fs::write(root.join(name), "two\n").unwrap();
            for noprefix in ["false", "true"] {
                git(&["config", "diff.noprefix", noprefix]);
                let patch = git(&["diff", "--", name]);
                let lines: Vec<&str> = patch.lines().collect();
                let place = crate::git::patch_place(|line| lines.get(line).map(|line| line.to_string()), lines.len() - 1);
                assert_eq!(place.unwrap_or_else(|| panic!("{patch}")).rel, *name);
            }
        }
        assert!(!git(&["status"]).contains('\u{1b}'));
    }

    /// Output with bytes that are no text arrives as it is said, and a
    /// character cut by the end of a read arrives whole.
    #[test]
    fn output_that_is_not_text_does_not_stop_the_stream() {
        struct Bits(Vec<Vec<u8>>);
        impl Read for Bits {
            fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
                let Some(next) = (!self.0.is_empty()).then(|| self.0.remove(0)) else { return Ok(0) };
                into[..next.len()].copy_from_slice(&next);
                Ok(next.len())
            }
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let bits = [b"\xe9 one".as_slice(), b"\xc3", b"\xa9 two", b"\xe2\x82"].map(<[u8]>::to_vec).to_vec();
        stream_out(&mut Bits(bits), &tx, 1, &Arc::new(AtomicUsize::new(1000)));
        let said: Vec<String> = rx
            .try_iter()
            .map(|action| match action {
                Action::GitOutput { chunk, .. } => chunk,
                _ => panic!("not output"),
            })
            .collect();
        assert_eq!(said, ["\u{fffd} one", "é two", "\u{fffd}"]);
    }

    /// Ignoring appends, never duplicates, and never rewrites what was already
    /// in the file — it is the user's file, and we are adding a line to it.
    /// What it appends is anchored, and a folder is written as a folder.
    #[test]
    fn ignoring_appends_once() {
        let root = crate::testing::temp_root().join(format!("te-gitignore-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "# mine\n/target/\n").unwrap();

        let (ok, said) = ignore(&root, &["build".into()]);
        assert!(ok, "{said}");
        let text = std::fs::read_to_string(root.join(".gitignore")).unwrap();
        assert_eq!(text, "# mine\n/target/\n/build\n");

        // A folder on disk is ignored as a folder.
        std::fs::create_dir_all(root.join("out")).unwrap();
        let (ok, said) = ignore(&root, &["out".into()]);
        assert!(ok, "{said}");
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "# mine\n/target/\n/build\n/out/\n"
        );

        // Again is not again.
        let (ok, said) = ignore(&root, &["build".into(), "out".into()]);
        assert!(ok, "{said}");
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "# mine\n/target/\n/build\n/out/\n"
        );

        // A file that has no trailing newline still gets a line of its own.
        std::fs::write(root.join(".gitignore"), "/target/").unwrap();
        ignore(&root, &["build".into()]);
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "/target/\n/build\n"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What a line has to say to be about one path: anchored to the root, a
    /// folder marked as one, and the glob characters in a name escaped.
    #[test]
    fn an_ignore_line_is_about_exactly_one_path() {
        assert_eq!(ignore_line("build", false), "/build");
        assert_eq!(ignore_line("build", true), "/build/");
        assert_eq!(ignore_line("src/a[1].txt", false), "/src/a\\[1\\].txt");
    }
}
