//! Running the command that installs a language server.
//!
//! A one-shot supervised subprocess, on a thread of its own like everything
//! else that touches the outside world. It streams what the command prints
//! back as `Action`s, so the popup that offered the install shows the install
//! happening in the same document — and the UI thread never waits on it.
//!
//! Nothing here decides *what* to run: the argv comes from the registry in
//! `lsp.rs`, and the user has seen it before this is called.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::syntax::Language;

/// Lines of output kept. An installer that prints a progress bar per file must
/// not turn into a document the size of the package it is downloading.
const MAX_LINES: usize = 400;

/// Run `argv`, streaming its output back for `language`.
pub fn run(actions: &Sender<Action>, language: Language, argv: Vec<String>) {
    let Some((command, args)) = argv.split_first() else {
        return;
    };
    let (command, args) = (command.clone(), args.to_vec());
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("install".into())
        .spawn(move || {
            let mut child = match Command::new(&command)
                .args(&args)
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
                        language,
                        ok: false,
                        detail,
                    });
                    return;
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
                                    language,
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

            let status = child.wait();
            let (ok, detail) = match status {
                Ok(status) if status.success() => (true, String::new()),
                Ok(status) => (false, format!("exited with {status}")),
                Err(err) => (false, err.to_string()),
            };
            let _ = actions.send(Action::InstallFinished {
                language,
                ok,
                detail,
            });
        })
        .expect("spawn install thread");
}
