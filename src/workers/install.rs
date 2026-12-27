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
use crate::workers::fs::FsHandle;
use crate::workers::lsp::{LspHandle, Plan, Root, ServerOp};
use crate::workers::program;

/// Run a plan, step by step, streaming output back for `language`.
///
/// Everything lands in the plan's own root — the editor's directory, never a
/// system prefix — so this never needs root and is undone by deleting it.
///
/// `running` are the servers it brings that run now. One that had to stop is
/// started again here when the install fails; when it does not, whoever hears
/// of it does so.
pub fn run(actions: &Sender<Action>, fs: &FsHandle, lsp: &LspHandle, language: Language, plan: Plan, running: Vec<(Language, Root)>) {
    let (actions, fs, lsp) = (actions.clone(), fs.clone(), lsp.clone());
    std::thread::Builder::new()
        .name("install".into())
        .spawn(move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let task = Work::new(format!("Installing {}", plan.command)).stopped_at(&cancel).start(&actions);
            let mut stopped = Vec::new();
            let let_go = || {
                stopped.clone_from(&running);
                lsp.release(running);
            };
            let done = plan.carry_out(&fs, let_go, || steps(&actions, language, &plan, &cancel));
            for (language, root) in stopped.into_iter().filter(|_| done.is_err()) {
                lsp.server(ServerOp::Restart, language, root);
            }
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
    let dir = plan.unfinished();
    for step in &plan.steps {
        let argv: Vec<&str> = step.argv.iter().map(String::as_str).collect();
        program::run(&argv, &step.env, dir.as_deref(), cancel, |line| {
            let _ = actions.send(Action::InstallOutput { job: Job::Server(language), line });
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workers::lsp::PlanStep;

    /// What Windows has of `curl` and `tar` cannot say every folder by its
    /// whole name: a user's own may have any letter in it.
    #[test]
    fn a_release_is_put_together_in_a_folder_of_any_name() {
        let root = crate::testing::temp_path("sérvers 中 ж");
        std::fs::create_dir_all(root.join("packed")).unwrap();
        std::fs::write(root.join("packed/server"), "runs").unwrap();
        let cancel = AtomicBool::new(false);
        program::run(&["tar", "-cf", "release.tar", "packed"], &[], Some(&root), &cancel, |_| {}).unwrap();
        // Fetched from a folder `curl` can name.
        let shelf = crate::testing::temp_path("release");
        std::fs::create_dir_all(&shelf).unwrap();
        std::fs::copy(root.join("release.tar"), shelf.join("release.tar")).unwrap();
        let url = crate::state::paths::file_url(&shelf.join("release.tar"));

        let folder = root.join("releases").join("server");
        let step = |argv: &[&str]| PlanStep { argv: argv.iter().map(|word| word.to_string()).collect(), env: Vec::new() };
        let plan = Plan {
            command: "server".into(),
            needs: "",
            steps: vec![step(&["curl", "-fsSL", "-o", "download", &url]), step(&["tar", "-xf", "download"])],
            root: root.clone(),
            folder: Some(folder.clone()),
        };
        let (actions, _heard) = crossbeam_channel::unbounded();
        for _ in 0..2 {
            plan.carry_out(&crate::workers::Workers::new().0.fs, || panic!("nothing runs"), || steps(&actions, Language::Lua, &plan, &cancel)).unwrap();
            assert_eq!(std::fs::read_to_string(folder.join("packed/server")).unwrap(), "runs");
        }
        assert_eq!(std::fs::read_dir(folder.parent().unwrap()).unwrap().count(), 1, "and nowhere else");
    }

    /// Every release there is for this machine, and one of each kind of package:
    /// what they bring starts here, and knows the protocol.
    #[test]
    #[ignore = "downloads servers; run by `make downloads`"]
    fn what_is_installed_answers() {
        use std::io::{Read, Write};
        use crate::workers::lsp::{candidates, install_plans};
        const PACKAGES: [&str; 2] = ["pyright-langserver", "jedi-language-server"];
        let (actions, _heard) = crossbeam_channel::unbounded();
        let mut silent = Vec::new();
        for language in [Language::Python, Language::Cpp, Language::Lua, Language::Markdown, Language::Java] {
            for plan in install_plans(language, &Default::default()).into_iter().filter(|plan| plan.folder.is_some() || PACKAGES.contains(&plan.command.as_str())) {
                println!("{}", plan.command);
                if let Err(why) = plan.carry_out(&crate::workers::Workers::new().0.fs, || (), || steps(&actions, language, &plan, &AtomicBool::new(false))) {
                    silent.push(format!("{}: {why}", plan.command));
                    continue;
                }
                let known = candidates(language).iter().find(|known| known.command == plan.command).unwrap();
                let program = crate::user::server_bin_dirs().iter().find_map(|dir| program::executable_in(dir, known.command, program::ENDINGS)).unwrap();
                let workspace = crate::testing::temp_path("workspace");
                let mut command = program::quiet(program);
                command.args(known.args.iter().map(|arg| arg.replace("{workspace}", &workspace.to_string_lossy())));
                let mut server = program::Running::start(command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())).unwrap();
                let hello = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"processId":null,"rootUri":null,"capabilities":{}}}"#;
                write!(server.stdin.as_mut().unwrap(), "Content-Length: {}\r\n\r\n{hello}", hello.len()).unwrap();
                let mut out = server.stdout.take().unwrap();
                let (tx, rx) = crossbeam_channel::bounded(1);
                std::thread::spawn(move || {
                    let (mut said, mut part) = (Vec::new(), [0; 4096]);
                    while let Ok(read @ 1..) = out.read(&mut part) {
                        said.extend_from_slice(&part[..read]);
                        if memchr::memmem::find(&said, b"\"capabilities\"").is_some() {
                            return tx.send(()).unwrap();
                        }
                    }
                });
                if rx.recv_timeout(std::time::Duration::from_secs(60)).is_err() {
                    silent.push(format!("{}: no answer", plan.command));
                }
                server.kill_all();
                server.wait().unwrap();
            }
        }
        assert!(silent.is_empty(), "{silent:#?}");
    }
}
