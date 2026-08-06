//! Running `git`, off the UI thread.
//!
//! One request is one thread: a `Run` is a short sequence of invocations in one
//! repository that stops at the first failure, and what it printed comes back
//! as a single `Action`. Nothing here decides what to run or where the answer
//! goes — `git::Op` builds the argv and `AppState` places the reply — so this
//! file is only the part that must not happen on the frame.
//!
//! Two things it is careful about:
//!
//! - **Output is capped.** `git log -p` in a repository with a decade of
//!   history is not a document anybody reads, and a rope the size of the
//!   history is a rope the editor then has to colour. The read stops at
//!   [`MAX_BYTES`] and says so.
//! - **Both pipes are drained.** A child blocked writing to a full stderr never
//!   exits, so stdout is read on a thread of its own while stderr is read here.
//!   Progress goes to stderr and the answer to stdout, and the two together are
//!   the story — so they are joined, in that order.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crossbeam_channel::Sender;

use crate::git::{Run, Step};
use crate::state::action::Action;

/// How much of one command's output is kept. A megabyte is around fifteen
/// thousand lines of patch — well past what is read, and small enough that
/// colouring it costs nothing anybody notices.
const MAX_BYTES: usize = 1 << 20;

/// Run a plan and report what it said.
///
/// Fire and forget, like every other worker here: the reply carries the request
/// id it was asked under, and the state layer drops one whose tab has gone.
pub fn run(actions: &Sender<Action>, req: u64, plan: Run) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git".into())
        .spawn(move || {
            let mut text = String::new();
            let mut ok = true;
            for step in &plan.steps {
                let (step_ok, out) = match step {
                    Step::Git(argv) => invoke(&plan.root, argv),
                    Step::Ignore(rel) => ignore(&plan.root, rel),
                };
                if !out.is_empty() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&out);
                }
                // A plan is a sentence: `add` then `commit`, `checkout` then
                // `pull`. Carrying on past a failed step is committing what was
                // never added.
                if !step_ok {
                    ok = false;
                    break;
                }
            }
            let _ = actions.send(Action::GitFinished { req, ok, text });
        })
        .expect("spawn git thread");
}

/// Ask a repository what branches it has, for the list the user picks from.
///
/// Its own request rather than a step of a plan: the answer is not output to
/// read, it is the rows of a palette, and the operation it belongs to has not
/// been decided on yet.
pub fn branches(actions: &Sender<Action>, req: u64, root: PathBuf, remotes: bool) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("git-branches".into())
        .spawn(move || {
            let mut argv = vec!["branch".to_string(), "--no-color".to_string()];
            if remotes {
                argv.push("--all".into());
            }
            let (ok, out) = invoke(&root, &argv);
            let branches = match ok {
                true => crate::git::parse_branches(&out),
                false => Vec::new(),
            };
            let _ = actions.send(Action::GitBranchesListed { req, branches, ok, detail: out });
        })
        .expect("spawn git-branches thread");
}

/// One `git` invocation in a directory: whether it worked, and what it said.
///
/// "Worked" is the exit status *and* what git printed: a `pull` that cannot
/// merge exits non-zero, and a `checkout` that cannot find the branch says
/// `error:` on stderr. Both are failures, and the user is told either way.
fn invoke(root: &std::path::Path, argv: &[String]) -> (bool, String) {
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
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return (false, "git is not installed, or not on the PATH".into())
        }
        Err(err) => return (false, format!("git: {err}")),
    };

    // Read stdout on a thread and stderr here: whichever fills first, neither
    // can block the child into never exiting.
    let out = child.stdout.take();
    let reader = std::thread::spawn(move || match out {
        Some(mut out) => capped(&mut out),
        None => String::new(),
    });
    let errors = match child.stderr.take() {
        Some(mut err) => capped(&mut err),
        None => String::new(),
    };
    let status = child.wait();
    let mut text = reader.join().unwrap_or_default();

    if !errors.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(errors.trim_end());
    }

    let ok = status.map(|s| s.success()).unwrap_or(false)
        && !text.trim_start().starts_with("fatal:")
        && !text.trim_start().starts_with("error:");
    (ok, text.trim_end().to_string())
}

/// Read a pipe to its end, or to [`MAX_BYTES`], whichever comes first.
///
/// The rest is drained and thrown away rather than left unread: closing the
/// pipe early kills the child with a broken pipe halfway through what it was
/// saying, and the exit status would then be about our reading rather than
/// about the command.
fn capped(stream: &mut impl Read) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut dropped = 0usize;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => match buf.len() < MAX_BYTES {
                true => buf.extend_from_slice(&chunk[..n.min(MAX_BYTES - buf.len())]),
                false => dropped += n,
            },
        }
    }
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if dropped > 0 {
        text.push_str(&format!("\n… and {dropped} bytes more, not shown\n"));
    }
    text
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
        let _ = std::fs::remove_dir_all(&root);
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

        let _ = std::fs::remove_dir_all(&root);
    }
}
