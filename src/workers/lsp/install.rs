//! How a server is installed into the editor's own folder.

use super::*;
use std::path::PathBuf;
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
}

impl Plan {
    /// Whether it lands in the editor's own folder, and nowhere else.
    pub fn is_ours(&self) -> bool {
        let root = self.root.to_string_lossy();
        let mut said = self.steps.iter().flat_map(|step| step.argv.iter().chain(step.env.iter().map(|(_, value)| value)));
        said.any(|word| word.contains(&*root))
    }

    /// Every language the installed server answers for: one install of
    /// `typescript-language-server` is JavaScript's, TypeScript's and TSX's.
    pub fn languages(&self) -> Vec<Language> {
        Language::ALL
            .iter()
            .copied()
            .filter(|language| candidates(*language).iter().any(|known| known.command == self.command))
            .collect()
    }
}

/// The candidates for a language that we can actually install, best first.
pub fn installable(language: Language) -> impl Iterator<Item = &'static Known> {
    candidates(language).iter().filter(|known| !known.install.is_empty())
}

/// Every candidate for a language that we can actually install, expanded, in
/// the registry's order. Empty when every one of them needs a package manager
/// we should not drive.
pub fn install_plans(language: Language) -> Vec<Plan> {
    let Some(root) = crate::user::servers_dir() else {
        return Vec::new();
    };
    installable(language)
        .map(|known| Plan {
            command: known.command.to_string(),
            needs: known.hint,
            steps: known
                .install
                .iter()
                .map(|step| PlanStep {
                    argv: step.argv.iter().map(|a| expand(a)).collect(),
                    env: expand_env(step.env),
                })
                .collect(),
            root: root.clone(),
        })
        .collect()
}
