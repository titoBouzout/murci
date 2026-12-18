//! Running the command that installs a language server.
//!
//! A one-shot supervised subprocess, on a thread of its own like everything
//! else that touches the outside world. It streams what the command prints
//! back as `Action`s, so the popup that offered the install shows the install
//! happening in the same document — and the UI thread never waits on it.
//!
//! Nothing here decides *what* to run: the argv comes from the registry in
//! `lsp::registry`, and the user has seen it before this is called.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::state::shelf::Job;
use crate::syntax::Language;
use crate::workers::lsp::{Plan, PlanStep};

/// Lines of output kept. An installer that prints a progress bar per file must
/// not turn into a document the size of the package it is downloading.
const MAX_LINES: usize = 400;

/// Run a plan, step by step, streaming output back for `language`.
///
/// Everything lands in the plan's own root — the editor's directory, never a
/// system prefix — so this never needs root and is undone by deleting it.
pub fn run(actions: &Sender<Action>, language: Language, plan: Plan) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("install".into())
        .spawn(move || {
            // The prefix has to exist before a package manager will write into
            // it. Ours to create, and nothing else's.
            if let Err(err) = std::fs::create_dir_all(plan.root.join("bin")) {
                let _ = actions.send(Action::InstallFinished {
                    job: Job::Server(language),
                    ok: false,
                    detail: format!("{}: {err}", plan.root.display()),
                });
                return;
            }
            for step in &plan.steps {
                if !run_step(&actions, language, step) {
                    return;
                }
            }
            let _ = actions.send(Action::InstallFinished {
                job: Job::Server(language),
                ok: true,
                detail: String::new(),
            });
        })
        .expect("spawn install thread");
}

/// One command of a plan. `false` when it failed — and it has already reported
/// how, because a plan stops at its first failed step.
fn run_step(actions: &Sender<Action>, language: Language, step: &PlanStep) -> bool {
    let Some((command, args)) = step.argv.split_first() else {
        return true;
    };
    let _ = actions.send(Action::InstallOutput {
        job: Job::Server(language),
        line: format!("$ {}", step.argv.join(" ")),
    });
    let mut child = match Command::new(command)
        .args(args)
        .envs(step.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // One stream: an installer's progress goes to stderr and its
        // result to stdout, and the two interleaved is the story.
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            let detail = if err.kind() == std::io::ErrorKind::NotFound {
                format!("{command} is not installed")
            } else {
                err.to_string()
            };
            let _ = actions.send(Action::InstallFinished {
                job: Job::Server(language),
                ok: false,
                detail,
            });
            return false;
        }
    };

    let mut streams: Vec<Box<dyn std::io::Read + Send>> = Vec::new();
    if let Some(out) = child.stdout.take() {
        streams.push(Box::new(out));
    }
    if let Some(err) = child.stderr.take() {
        streams.push(Box::new(err));
    }
    // One reader thread per pipe: a full pipe blocks the child, and a
    // child blocked on stderr never exits.
    let readers: Vec<_> = streams
        .into_iter()
        .map(|stream| {
            let actions = actions.clone();
            std::thread::spawn(move || {
                let mut lines = 0usize;
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    lines += 1;
                    if lines > MAX_LINES {
                        continue;
                    }
                    if actions
                        .send(Action::InstallOutput {
                            job: Job::Server(language),
                            line: if lines == MAX_LINES {
                                "…".to_string()
                            } else {
                                line
                            },
                        })
                        .is_err()
                    {
                        return;
                    }
                }
            })
        })
        .collect();
    for reader in readers {
        let _ = reader.join();
    }

    let (ok, detail) = match child.wait() {
        Ok(status) if status.success() => (true, String::new()),
        Ok(status) => (false, format!("{command} {status}")),
        Err(err) => (false, err.to_string()),
    };
    if !ok {
        let _ = actions.send(Action::InstallFinished {
            job: Job::Server(language),
            ok,
            detail,
        });
    }
    ok
}
