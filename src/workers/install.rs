//! Running the command that installs a language server.
//!
//! A one-shot supervised subprocess, on a thread of its own like everything
//! else that touches the outside world. It streams what the command prints
//! back as `Action`s, for the tab that ran the install or the one that opens if
//! it fails — and the UI thread never waits on it.
//!
//! Nothing here decides *what* to run: the argv comes from the registry in
//! `lsp::registry`, and only runs because the user asked for the install.

use crossbeam_channel::Sender;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::state::action::Action;
use crate::state::progress::{Ended, Work};
use crate::state::shelf::Job;
use crate::syntax::Language;
use crate::workers::lsp::Plan;
use crate::workers::program;

/// Run a plan, step by step, streaming output back for `language`.
///
/// Everything lands in the plan's own root — the editor's directory, never a
/// system prefix — so this never needs root and is undone by deleting it.
pub fn run(actions: &Sender<Action>, language: Language, plan: Plan) {
    let actions = actions.clone();
    std::thread::Builder::new()
        .name("install".into())
        .spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let task = Work::new(format!("Installing {}", plan.command)).stopped_at(&cancel).start(&actions);
            let done = plan.carry_out(|| steps(&actions, language, &plan, &cancel));
            task.finish(Ended::of(&done, &cancel));
            let _ = actions.send(Action::InstallFinished {
                job: Job::Server(language),
                ok: done.is_ok(),
                stopped: done.is_err() && cancel.load(Ordering::Relaxed),
                detail: done.err().unwrap_or_default(),
            });
        })
        .expect("spawn install thread");
}

/// A plan stops at the first of its steps that fails.
fn steps(actions: &Sender<Action>, language: Language, plan: &Plan, cancel: &AtomicBool) -> Result<(), String> {
    // A package manager will not write into a prefix that does not exist.
    std::fs::create_dir_all(plan.root.join("bin")).map_err(|err| format!("{}: {err}", plan.root.display()))?;
    for step in &plan.steps {
        let argv: Vec<&str> = step.argv.iter().map(String::as_str).collect();
        program::run(&argv, &step.env, cancel, |line| {
            let _ = actions.send(Action::InstallOutput { job: Job::Server(language), line });
        })?;
    }
    Ok(())
}
