//! How a server is installed into the editor's own folder.

use super::*;
use std::collections::HashSet;
use crate::syntax::Language;
use crate::user::external::External;
use crate::disk::{clear, swap};
use crate::workers::fs::FsHandle;

/// One command of an install, ready to run: no placeholders left, so what is
/// shown to the user and what is executed are the same strings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStep {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// How to install a server, and where it will land.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub command: String,
    /// What the install needs on this machine (`Known::hint`): what tells one
    /// candidate from another when picking.
    pub needs: &'static str,
    pub steps: Vec<PlanStep>,
    pub root: PathBuf,
    /// The folder of a server that is downloaded. Its steps run in the one
    /// it is put together in, and name nothing but what is there: the `curl`
    /// and `tar` of Windows lose their way by an accent in a whole path.
    pub folder: Option<PathBuf>,
}

/// What the archive of a release is called, beside what was in it.
pub const ARCHIVE: &str = "download";

/// Where a release is put together: beside its folder, so that what is found
/// there is only ever whole.
fn unfinished(folder: &Path) -> PathBuf {
    folder.with_extension("new")
}

impl Plan {
    /// Where its steps run, and what they make is put together.
    pub fn unfinished(&self) -> Option<PathBuf> {
        self.folder.as_deref().map(unfinished)
    }

    /// Run `steps` with a release's folder out of the way of them, and put it
    /// in place if they end well. `let_go` is asked to stop what runs from the
    /// one there is, where that keeps it from being moved. No folder is looked
    /// at while something is put where it stays; a download may take long.
    pub fn carry_out(&self, fs: &FsHandle, let_go: impl FnOnce(), steps: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let Some(folder) = &self.folder else {
            // Written over where they are, which Windows refuses for a program
            // that is running.
            if cfg!(windows) {
                let_go();
            }
            let _quiet = fs.quiet().wait();
            return steps();
        };
        let new = unfinished(folder);
        clear(&new)?;
        std::fs::create_dir_all(&new).map_err(|err| format!("{}: {err}", new.display()))?;
        let done = steps().and_then(|()| {
            let _quiet = fs.quiet().wait();
            clear(&new.join(ARCHIVE))?;
            swap(folder, &new, &folder.with_extension("old"), let_go)
        });
        if let Err(why) = done {
            clear(&new).map_err(|left| format!("{why}; {left}"))?;
            return Err(why);
        }
        Ok(())
    }

    /// Whether it lands in the editor's own folder, and nowhere else.
    pub fn is_ours(&self) -> bool {
        let root = self.root.to_string_lossy();
        let mut said = self.steps.iter().flat_map(|step| step.argv.iter().chain(step.env.iter().map(|(_, value)| value)));
        self.folder.is_some() || said.any(|word| word.contains(&*root))
    }

    /// Every server this install brings: one package has those of HTML, CSS
    /// and JSON.
    pub fn servers(&self) -> HashSet<&'static str> {
        let all = || every().filter(|known| !known.install.is_empty());
        let Some(this) = all().find(|known| known.command == self.command) else {
            return HashSet::new();
        };
        all().filter(|known| known.install == this.install).map(|known| known.command).collect()
    }

    /// Every language they are for: that of `typescript-language-server` is
    /// JavaScript's, TypeScript's and TSX's.
    pub fn languages(&self) -> Vec<Language> {
        let servers = self.servers();
        Language::ALL.iter().copied().filter(|language| installable(*language).any(|known| servers.contains(known.command))).collect()
    }
}

/// The candidates for a language that we can actually install, best first.
pub fn installable(language: Language) -> impl Iterator<Item = &'static Known> {
    known_for(language).filter(|known| !known.install.is_empty())
}

/// Every candidate for a language that we can actually install, expanded, in
/// the registry's order. Empty when every one of them needs a package manager
/// we should not drive.
pub fn install_plans(language: Language, external: &External) -> Vec<Plan> {
    installable(language).filter_map(|known| install_plan(known, external)).collect()
}

/// The same by its name, whatever it is for.
pub fn install_plan_of(name: &str, external: &External) -> Option<Plan> {
    by_name(name).and_then(|known| install_plan(known, external))
}

/// How one server is installed here, if it can be.
pub fn install_plan(known: &Known, external: &External) -> Option<Plan> {
    let root = crate::user::servers_dir().filter(|_| !known.install.is_empty())?;
    let folder = known.release.map(|release| root.join(release.folder));
    let steps = known.install.iter().map(|step| PlanStep {
        argv: step.argv.iter().map(|word| expand_word(word, external)).collect(),
        env: expand_env(step.env),
    });
    Some(Plan { command: known.command.to_string(), needs: known.hint, steps: steps.collect(), root, folder })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `external.json` says is what is run, for this machine.
    #[test]
    fn an_install_downloads_what_the_user_said() {
        let said = |language, external: &External| -> Vec<String> {
            install_plans(language, external).into_iter().flat_map(|plan| plan.steps).flat_map(|step| step.argv).collect()
        };
        let theirs = External {
            jdtls: "https://mirror.test/jdtls.tar.gz".into(),
            intelephense: "intelephense@1.0".into(),
            marksman: "https://mirror.test/{platform}".into(),
            ..External::default()
        };
        assert!(said(Language::Java, &theirs).contains(&theirs.jdtls));
        let php = said(Language::Php, &theirs);
        assert!(php.contains(&theirs.intelephense) && !php.contains(&External::default().intelephense));
        if let Some(url) = said(Language::Markdown, &theirs).into_iter().find(|word| word.starts_with("https:")) {
            assert!(url.starts_with("https://mirror.test/marksman") && !url.contains('{'), "{url}");
        }
        // An address left empty is the built-in one.
        let empty = External { jdtls: String::new(), ..External::default() };
        assert!(said(Language::Java, &empty).contains(&External::default().jdtls));
    }

    /// The folder in a release is called by its version, whichever that is.
    #[test]
    fn a_release_of_any_version_is_found() {
        let root = crate::testing::temp_path("servers-versions");
        std::fs::create_dir_all(root.join("releases/clangd/clangd_99.0.0/bin")).unwrap();
        assert_eq!(known::release_bin_dirs(&root, "clangd"), [root.join("releases/clangd").join("clangd_99.0.0").join("bin")]);
        assert_eq!(known::release_bin_dirs(&root, "jdtls"), [root.join("releases/jdtls").join("bin")]);
        // What one brings is not for another to find.
        assert!(known::release_bin_dirs(&root, "java").is_empty());
    }

    /// One that is stopped or fails leaves the server there was, and nothing
    /// that would be taken for a server.
    #[test]
    fn a_release_is_put_in_place_whole_or_not_at_all() {
        let root = crate::testing::temp_path("servers-release");
        let folder = root.join("marksman");
        let plan = Plan { command: "marksman".into(), needs: "", steps: Vec::new(), root, folder: Some(folder.clone()) };
        let download = |text: &str| {
            let new = unfinished(&folder);
            std::fs::create_dir_all(&new).expect("a folder");
            std::fs::write(new.join(ARCHIVE), "an archive").expect("write");
            std::fs::write(new.join("marksman"), text).expect("write");
        };
        let failed = || {
            download("half");
            Err("stopped".to_string())
        };
        let held = || std::fs::read_to_string(folder.join("marksman")).ok();

        assert_eq!(plan.carry_out(&crate::workers::Workers::new().0.fs, || (), failed).unwrap_err(), "stopped");
        assert!(!folder.exists() && !unfinished(&folder).exists());
        for version in ["one", "two"] {
            plan.carry_out(&crate::workers::Workers::new().0.fs, || (), || { download(version); Ok(()) }).expect("in place");
            assert_eq!(held().as_deref(), Some(version));
            assert!(!folder.join(ARCHIVE).exists() && !unfinished(&folder).exists());
        }
        plan.carry_out(&crate::workers::Workers::new().0.fs, || (), failed).unwrap_err();
        assert_eq!(held().as_deref(), Some("two"), "the one there was");
    }

    /// A server running from the folder is only asked to go when it is in the
    /// way, once the new one is whole; and when it stays, nothing is lost.
    #[test]
    fn a_running_server_is_stopped_only_to_be_replaced() {
        let root = crate::testing::temp_path("servers-running");
        let folder = root.join("server");
        std::fs::create_dir_all(&folder).unwrap();
        let held = std::cell::RefCell::new(None);
        let install = |let_go: &dyn Fn()| {
            let plan = Plan { command: "server".into(), needs: "", steps: Vec::new(), root: root.clone(), folder: Some(folder.clone()) };
            plan.carry_out(&crate::workers::Workers::new().0.fs, let_go, || {
                std::fs::create_dir_all(unfinished(&folder)).unwrap();
                std::fs::write(unfinished(&folder).join("server"), "new").unwrap();
                Ok(())
            })
        };
        let start = || {
            std::fs::write(folder.join("server"), "old").unwrap();
            *held.borrow_mut() = Some(std::fs::File::open(folder.join("server")).unwrap());
        };
        let version = || std::fs::read_to_string(folder.join("server")).unwrap();
        let entries = || std::fs::read_dir(&root).unwrap().count();

        // One that will not go. Only Windows minds.
        start();
        assert_eq!(install(&|| ()).is_err(), cfg!(windows));
        assert_eq!((version().as_str(), entries()), (if cfg!(windows) { "old" } else { "new" }, 1));

        held.take();
        start();
        let asked = std::cell::Cell::new(0);
        install(&|| {
            asked.set(asked.get() + 1);
            held.take();
        })
        .unwrap();
        assert_eq!(asked.get(), i32::from(cfg!(windows)));
        assert_eq!((version().as_str(), entries()), ("new", 1));
        // And none at all is asked when nothing is in the way.
        held.take();
        install(&|| panic!("nothing runs")).unwrap();

        // A program that runs, rather than a file somebody reads.
        #[cfg(windows)]
        {
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
            let program = folder.join("server.exe");
            std::fs::copy(system.join("ping.exe"), &program).unwrap();
            let mut command = crate::workers::program::quiet(&program);
            command.args(["-n", "60", "127.0.0.1"]).stdout(std::process::Stdio::null());
            let running = std::cell::RefCell::new(command.spawn().unwrap());
            asked.set(0);
            install(&|| {
                asked.set(asked.get() + 1);
                running.borrow_mut().kill().unwrap();
                running.borrow_mut().wait().unwrap();
            })
            .unwrap();
            assert_eq!((asked.get(), version().as_str(), entries()), (1, "new", 1), "nothing left behind");
        }
    }
}
