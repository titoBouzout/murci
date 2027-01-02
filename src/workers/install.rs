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
use crate::workers::lsp::{Key, LspHandle, Plan, ServerOp};
use crate::workers::program;

/// Run a plan, step by step, streaming output back for `language`.
///
/// Everything lands in the plan's own root — the editor's directory, never a
/// system prefix — so this never needs root and is undone by deleting it.
///
/// `running` are the servers it brings that run now. One that had to stop is
/// started again here when the install fails; when it does not, whoever hears
/// of it does so.
pub fn run(actions: &Sender<Action>, fs: &FsHandle, lsp: &LspHandle, language: Language, plan: Plan, running: Vec<Key>) {
    let (actions, fs, lsp) = (actions.clone(), fs.clone(), lsp.clone());
    crate::workers::start("install", move || {
            let cancel = Arc::new(AtomicBool::new(false));
            let task = Work::new(format!("Installing {}", plan.command)).stopped_at(&cancel).start(&actions);
            let mut stopped = Vec::new();
            let let_go = || {
                stopped.clone_from(&running);
                lsp.release(running);
            };
            let turn = match plan.folder {
                Some(_) => Ok(None),
                None => turn(&cancel).map(Some),
            };
            let done = turn.and_then(|_turn| plan.carry_out(&fs, let_go, || steps(&actions, language, &plan, &cancel)));
            for by in stopped.into_iter().filter(|_| done.is_err()) {
                lsp.server(ServerOp::Restart, by);
            }
            task.finish(Ended::of(&done, &cancel));
            let _ = actions.send(Action::InstallFinished {
                job: Job::Server(language),
                ok: done.is_ok(),
                stopped: done.is_err() && cancel.load(Ordering::Relaxed),
                detail: done.err().unwrap_or_default(),
            });
        });
}

/// Wait for the installs that write where this one does, which share packages.
fn turn(cancel: &AtomicBool) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    static SHARED: std::sync::Mutex<()> = std::sync::Mutex::new(());
    loop {
        match SHARED.try_lock() {
            Ok(held) => return Ok(held),
            Err(std::sync::TryLockError::Poisoned(left)) => return Ok(left.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) if cancel.load(Ordering::Relaxed) => return Err("stopped".into()),
            // Stopped while it waits, it has to hear of that as well.
            Err(std::sync::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(100)),
        }
    }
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

    /// Every server this machine can install, or those `MURCI_DOWNLOADS` names:
    /// what each install brings starts here, and knows the protocol.
    #[test]
    #[ignore = "downloads servers; run by `make downloads`"]
    fn what_is_installed_answers() {
        use crate::workers::lsp::{every, install_plan, Known};
        /// Nobody waits for these to be downloaded every time.
        const TOO_BIG: &[&str] = &["ltex-ls-plus", "ada_language_server"];
        /// These say nothing without the language they are of.
        const OF_A_LANGUAGE: &[(&str, &str)] = &[("crystalline", "crystal"), ("fish-lsp", "fish"), ("elixir-ls", "elixir"), ("golangci-lint-langserver", "golangci-lint")];
        /// And these are not for a Python this new.
        const OF_AN_OLDER_PYTHON: &[&str] = &["cmake-language-server", "nginx-language-server"];
        /// And these for a Java newer than most machines have.
        const OF_A_NEWER_JAVA: &[&str] = &["pkl-lsp"];
        let java = std::process::Command::new("java").arg("--version").output().ok().and_then(|out| {
            let said = String::from_utf8_lossy(&out.stdout).into_owned();
            said.split_whitespace().nth(1)?.split('.').next()?.parse::<u32>().ok()
        });
        let is_newer = java.is_some_and(|version| version >= 22);
        let is_older = std::process::Command::new("python3").args(["-c", "import sys; sys.exit(sys.version_info >= (3, 14))"]).status().is_ok_and(|status| status.success());
        let asked = std::env::var("MURCI_DOWNLOADS").unwrap_or_default();
        let asked: Vec<&str> = asked.split([',', ' ']).filter(|name| !name.is_empty()).collect();
        let here = |program: &str| program::on_path(&program::installer(program)).is_some() || std::path::Path::new(program).components().count() > 1;
        let mut waiting: Vec<(&Known, Plan)> = Vec::new();
        for known in every() {
            let wanted = if asked.is_empty() { !TOO_BIG.contains(&known.command) } else { asked.contains(&known.command) };
            let Some(plan) = install_plan(known, &Default::default()).filter(|_| wanted) else { continue };
            let can = known.install.iter().all(|step| here(step.argv[0])) && known.runs_by().is_none_or(here) && OF_A_LANGUAGE.iter().all(|(name, needs)| *name != known.command || here(needs)) && (is_older || !OF_AN_OLDER_PYTHON.contains(&known.command)) && (is_newer || !OF_A_NEWER_JAVA.contains(&known.command));
            if can && !waiting.iter().any(|(other, _)| other.command == known.command) {
                waiting.push((known, plan));
            }
        }
        // What writes in the same folder takes turns; each release has its own.
        let (releases, packages): (Vec<_>, Vec<_>) = waiting.into_iter().partition(|(_, plan)| plan.folder.is_some());
        let (npm, others): (Vec<_>, Vec<_>) = packages.into_iter().partition(|(known, _)| known.install[0].argv[0] == "npm");
        let mut queues = vec![npm, others, Vec::new(), Vec::new(), Vec::new()];
        for (at, release) in releases.into_iter().enumerate() {
            queues[2 + at % 3].push(release);
        }
        let silent = std::thread::scope(|scope| {
            let started: Vec<_> = queues
                .into_iter()
                .map(|queue| scope.spawn(move || queue.iter().filter_map(|(known, plan)| {
                    let said = installed_and_greeted(known, plan);
                    println!("{}: {}", known.command, said.as_ref().err().map_or("answers", String::as_str));
                    said.err().map(|why| format!("{}: {why}", known.command))
                }).collect::<Vec<_>>()))
                .collect();
            started.into_iter().flat_map(|queue| queue.join().unwrap()).collect::<Vec<_>>()
        });
        assert!(silent.is_empty(), "{silent:#?}");
    }

    fn installed_and_greeted(known: &crate::workers::lsp::Known, plan: &Plan) -> Result<(), String> {
        use std::io::{Read, Write};
        use std::process::Stdio;
        let (actions, _heard) = crossbeam_channel::unbounded();
        plan.carry_out(&crate::workers::Workers::new().0.fs, || (), || steps(&actions, Language::PlainText, plan, &AtomicBool::new(false)))?;
        let (program, args) = known.as_started(&crate::testing::temp_path("workspace")).ok_or("it is not where its install leaves it")?;
        let mut command = program::quiet(program);
        command.args(args).envs(crate::workers::lsp::environment_of(known)).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let folder = crate::testing::temp_path("greeted").join(known.command);
        std::fs::create_dir_all(&folder).unwrap();
        // Or these will not start.
        for (name, text) in [("sgconfig.yml", "ruleDirs: []\n"), (".flowconfig", "")] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        command.current_dir(&folder);
        let hello = crate::workers::lsp::initialize(Some(&folder), known.options(&folder)).to_string();
        let mut server = program::Running::start(&mut command).map_err(|err| err.to_string())?;
        write!(server.stdin.as_mut().unwrap(), "Content-Length: {}\r\n\r\n{hello}", hello.len()).map_err(|err| err.to_string())?;
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut out = server.stdout.take().unwrap();
        std::thread::spawn(move || {
            let (mut said, mut part) = (Vec::new(), [0; 4096]);
            while let Ok(read @ 1..) = out.read(&mut part) {
                said.extend_from_slice(&part[..read]);
                if memchr::memmem::find(&said, b"\"capabilities\"").is_some() {
                    return tx.send(()).unwrap();
                }
            }
        });
        let mut wrong = server.stderr.take().unwrap();
        let complaint = std::thread::spawn(move || {
            let mut said = Vec::new();
            wrong.read_to_end(&mut said).map(|_| String::from_utf8_lossy(&said[..said.len().min(600)]).into_owned())
        });
        // Its end is heard at once; what is waited out is one that says nothing.
        let answered = rx.recv_timeout(std::time::Duration::from_secs(60)).is_ok();
        server.kill_all();
        server.wait().map_err(|err| err.to_string())?;
        let complaint = complaint.join().unwrap().map_err(|err| err.to_string())?;
        if answered { Ok(()) } else { Err(format!("no answer: {complaint}")) }
    }
}
