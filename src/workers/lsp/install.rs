//! How a server is installed into the editor's own folder.

use super::*;
use crate::syntax::Language;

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
    /// The folder of a server that is downloaded.
    pub folder: Option<PathBuf>,
}

/// What the archive of a release is called, beside what was in it.
const ARCHIVE: &str = "download";

/// Where a release is put together: beside its folder, so that what is found
/// there is only ever whole.
fn unfinished(folder: &Path) -> PathBuf {
    folder.with_extension("new")
}

fn clear(path: &Path) -> Result<(), String> {
    match crate::workers::delete::any(path) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {err}", path.display())),
        _ => Ok(()),
    }
}

impl Plan {
    /// Run `steps` with a release's folder out of the way of them, and put it
    /// in place if they end well.
    pub fn carry_out(&self, steps: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let Some(folder) = &self.folder else {
            return steps();
        };
        let new = unfinished(folder);
        clear(&new)?;
        let done = steps().and_then(|()| {
            clear(&new.join(ARCHIVE))?;
            clear(folder)?;
            std::fs::rename(&new, folder).map_err(|err| format!("{}: {err}", folder.display()))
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
        said.any(|word| word.contains(&*root))
    }

    /// Every language this install brings a server for: that of
    /// `typescript-language-server` is JavaScript's, TypeScript's and TSX's,
    /// and one package has the servers of HTML, CSS and JSON.
    pub fn languages(&self) -> Vec<Language> {
        let all = || Language::ALL.iter().copied();
        let Some(this) = all().flat_map(installable).find(|known| known.command == self.command) else {
            return Vec::new();
        };
        all().filter(|language| installable(*language).any(|known| known.install == this.install)).collect()
    }
}

/// The candidates for a language that we can actually install, best first. None
/// where `MURCI_LSP_*` names its server: another would be installed for nothing.
pub fn installable(language: Language) -> impl Iterator<Item = &'static Known> {
    let ours = if override_of(language).is_some() { &[] } else { candidates(language) };
    ours.iter().filter(|known| !known.install.is_empty())
}

/// Every candidate for a language that we can actually install, expanded, in
/// the registry's order. Empty when every one of them needs a package manager
/// we should not drive.
pub fn install_plans(language: Language) -> Vec<Plan> {
    let Some(root) = crate::user::servers_dir() else {
        return Vec::new();
    };
    installable(language)
        .map(|known| {
            let folder = known.release.map(|release| root.join(release.folder));
            let new = folder.as_deref().map(unfinished).unwrap_or_default();
            let steps = known.install.iter().map(|step| PlanStep {
                argv: step.argv.iter().map(|a| expand(a).replace("{new}", &new.to_string_lossy())).collect(),
                env: expand_env(step.env),
            });
            Plan { command: known.command.to_string(), needs: known.hint, steps: steps.collect(), root: root.clone(), folder }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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

        assert_eq!(plan.carry_out(failed).unwrap_err(), "stopped");
        assert!(!folder.exists() && !unfinished(&folder).exists());
        for version in ["one", "two"] {
            plan.carry_out(|| { download(version); Ok(()) }).expect("in place");
            assert_eq!(held().as_deref(), Some(version));
            assert!(!folder.join(ARCHIVE).exists() && !unfinished(&folder).exists());
        }
        plan.carry_out(failed).unwrap_err();
        assert_eq!(held().as_deref(), Some("two"), "the one there was");
    }
}
