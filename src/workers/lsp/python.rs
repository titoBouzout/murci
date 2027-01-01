//! The virtual environment of a Python project: where its packages are. A
//! server is started in it as a terminal is, since each asks about it in
//! settings of its own and all of them look for `python` on the `PATH`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const NAMES: [&str; 2] = [".venv", "venv"];

pub(super) fn is_environment(name: &str) -> bool {
    NAMES.contains(&name)
}

pub(super) fn environment_in(root: &Path) -> Option<PathBuf> {
    NAMES.iter().map(|name| root.join(name)).find(|dir| dir.join("pyvenv.cfg").is_file())
}

/// The `PATH` of a server: what is in its project's environment, what is beside
/// it in ours, then `theirs`. Our own environments are after all of it: each has
/// a `python` too, which knows of no project's packages.
pub(super) fn path_with(environment: Option<&Path>, ours: Vec<PathBuf>, theirs: &OsStr) -> Vec<PathBuf> {
    let (own, beside): (Vec<_>, Vec<_>) = ours.into_iter().partition(|dir| dir.ancestors().nth(2).is_some_and(|dir| dir.ends_with(crate::user::ENVIRONMENTS)));
    environment.map(programs_of).into_iter().chain(beside).chain(std::env::split_paths(theirs)).chain(own).collect()
}

/// Where its programs are.
fn programs_of(environment: &Path) -> PathBuf {
    environment.join(if cfg!(windows) { "Scripts" } else { "bin" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_an_environment_by_what_is_in_it() {
        let root = crate::testing::temp_path("python-environment");
        std::fs::create_dir_all(root.join(".venv")).expect("a folder");
        std::fs::create_dir_all(root.join("venv")).expect("a folder");
        assert_eq!(environment_in(&root), None);
        std::fs::write(root.join("venv/pyvenv.cfg"), "").expect("a file");
        assert_eq!(environment_in(&root), Some(root.join("venv")));
    }

    #[test]
    fn the_python_of_a_project_is_found_before_any_other() {
        let ours = vec![PathBuf::from("/s/bin"), PathBuf::from("/s").join("venvs").join("ty").join("bin")];
        let theirs = std::env::join_paths(["/usr/bin"]).expect("a path");
        let environment = Path::new("/p/.venv");
        let path = path_with(Some(environment), ours, &theirs);
        assert_eq!(path, [programs_of(environment), "/s/bin".into(), "/usr/bin".into(), "/s/venvs/ty/bin".into()]);
    }
}
