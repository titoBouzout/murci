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
//!   kills the child. A `pull` against an unreachable host is otherwise the
//!   editor's business for as long as TCP feels like it.
//! - **Output is capped.** A megabyte in, the rest is drained and dropped: a
//!   rope the size of the history is a rope the editor then has to colour.
//! - **Both pipes are drained.** A child blocked writing to a full stderr never
//!   exits, so each pipe is read on a thread of its own while this one waits on
//!   the child. Progress goes to stderr and the answer to stdout, and the two
//!   interleaved are the story.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;

use crate::git::{Outcome, Run, Step};
use crate::state::action::Action;

/// How much of one run's output is kept. A megabyte is around fifteen thousand
/// lines of patch — well past what is read, and small enough that colouring it
/// costs nothing anybody notices.
const MAX_BYTES: usize = 1 << 20;

/// How often the child is looked in on: often enough that Cancel feels like a
/// button, rarely enough to be nothing at all on a run that takes a minute.
const TICK: std::time::Duration = std::time::Duration::from_millis(30);

/// Run a plan, reporting what it says as it says it.
///
/// Fire and forget, like every other worker here: the replies carry the request
/// id it was asked under, and the state layer drops the ones whose tab has gone.
/// `cancel` is the UI thread's one way in — set it, and this stops.
pub fn run(actions: &Sender<Action>, req: u64, plan: Run, cancel: Arc<AtomicBool>) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git".into())
        .spawn(move || {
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
            let out = Command::new("git")
                .args(&argv)
                .current_dir(&root)
                .stdin(Stdio::null())
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("GIT_OPTIONAL_LOCKS", "0")
                .output();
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
    let mut child = match Command::new("git")
        .args(argv)
        .current_dir(root)
        // Nothing here may ever wait on a person: a git that wants a password
        // or an editor would otherwise sit there forever with no window to
        // type into. It fails instead, and says so.
        .stdin(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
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

    let status = wait(&mut child, cancel);
    for reader in readers {
        let _ = reader.join();
    }

    if cancel.load(Ordering::Relaxed) {
        return Outcome::Cancelled;
    }
    // A non-zero exit is a failure for everything except the one command whose
    // answer *is* its exit status: `diff --no-index` says "they differ" with a
    // 1, and having found a difference is not something going wrong.
    match status {
        Ok(status) if status.success() => Outcome::Done,
        Ok(status) if op.ok_exit(status.code()) => Outcome::Done,
        _ => Outcome::Failed,
    }
}

/// Wait for the child, looking in often enough that Cancel is a button.
///
/// `kill` rather than a signal: the child is git, and the thing to do with a
/// clone that is not wanted any more is to stop it. What it half-wrote is the
/// user's to clear up, exactly as it would be from a terminal.
fn wait(child: &mut Child, cancel: &Arc<AtomicBool>) -> std::io::Result<std::process::ExitStatus> {
    let mut killed = false;
    loop {
        if !killed && cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            killed = true;
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => std::thread::sleep(TICK),
            Err(err) => return Err(err),
        }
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
        pending.extend_from_slice(&chunk[..read]);
        let valid = match std::str::from_utf8(&pending) {
            Ok(text) => text.len(),
            Err(err) => err.valid_up_to(),
        };
        if valid == 0 {
            continue;
        }
        let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
        pending.drain(..valid);
        say(actions, req, budget, &text);
    }
    if !pending.is_empty() {
        let text = String::from_utf8_lossy(&pending).into_owned();
        say(actions, req, budget, &text);
    }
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

/// Append what was picked to the repository's `.gitignore`.
///
/// The one entry on the Git menu that is not a git command — git has no way to
/// say "ignore this", it has a file that says so. The repository's own, not the
/// nearest one going up: which file a line lands in should be something you can
/// predict from the row you right-clicked.
fn ignore(root: &std::path::Path, rel: &[String]) -> (bool, String) {
    if rel.is_empty() {
        return (false, "nothing picked to ignore".into());
    }
    let path = root.join(".gitignore");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut text = existing.replace("\r\n", "\n");
    let mut added: Vec<&str> = Vec::new();
    for entry in rel {
        // Already there is already done: a menu entry pressed twice must not
        // write the same line twice.
        if text.lines().any(|line| line.trim() == entry) {
            continue;
        }
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(entry);
        text.push('\n');
        added.push(entry);
    }
    if added.is_empty() {
        return (true, format!("already ignored: {}", rel.join(" ")));
    }
    match std::fs::write(&path, &text) {
        Ok(()) => (true, format!("ignored: {}", added.join(" "))),
        Err(err) => (false, format!("{}: {err}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ignoring appends, never duplicates, and never rewrites what was already
    /// in the file — it is the user's file, and we are adding a line to it.
    #[test]
    fn ignoring_appends_once() {
        let root = std::env::temp_dir().join(format!("te-gitignore-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "# mine\ntarget\n").unwrap();

        let (ok, said) = ignore(&root, &["build".into()]);
        assert!(ok, "{said}");
        let text = std::fs::read_to_string(root.join(".gitignore")).unwrap();
        assert_eq!(text, "# mine\ntarget\nbuild\n");

        // Again is not again.
        let (ok, said) = ignore(&root, &["build".into(), "target".into()]);
        assert!(ok, "{said}");
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "# mine\ntarget\nbuild\n"
        );

        // A file that has no trailing newline still gets a line of its own.
        std::fs::write(root.join(".gitignore"), "target").unwrap();
        ignore(&root, &["build".into()]);
        assert_eq!(
            std::fs::read_to_string(root.join(".gitignore")).unwrap(),
            "target\nbuild\n"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }
}
