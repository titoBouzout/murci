//! Finding a TypeScript that is its own language server: from 7 on the package
//! is a native `tsc`, and `tsc --lsp` is the server.

use std::path::{Path, PathBuf};

/// The first release whose own server is used: the one before it had no way to
/// be told that a folder changed, and answered from what it had read once.
pub(super) const FROM: (u32, u32) = (7, 1);

/// Whether a file of this name coming, going or changing means packages were
/// installed: what is under `node_modules` is watched by nobody.
pub(super) fn is_install(name: &str) -> bool {
    matches!(name, "node_modules" | "package-lock.json" | "npm-shrinkwrap.json" | "yarn.lock" | "pnpm-lock.yaml" | "bun.lock" | "bun.lockb")
}

/// Whether what `typescript-language-server` just logged is that the `tsserver`
/// under it is gone. Killed by a signal, that is all it does about it: it goes
/// on running, and answers everything with nothing.
pub(super) fn lost_its_compiler(command: &str, logged: &str) -> bool {
    super::registry::name_of(command) == "typescript-language-server" && logged.contains("[tsserver] Exited")
}

/// Why, by what it logged on the way there.
pub(super) fn why_lost(log: &str) -> String {
    match log.contains("heap out of memory") {
        true => "tsserver ran out of memory (maxTsServerMemory in lsp.json)".into(),
        false => "tsserver ended (its log says more)".into(),
    }
}

const MANIFEST: &str = "package.json";

/// Our own copy's folder under `servers/`. Apart from the other npm packages,
/// where `typescript` is the one `typescript-language-server` drives.
pub(super) const OURS: &str = "typescript";

/// The one a project has, when it is new enough. The nearest package decides,
/// as it does for node: an older one there is the project's answer.
pub(super) fn of_project(root: &Path) -> Option<PathBuf> {
    root.ancestors().map(package_under).find(|package| package.join(MANIFEST).is_file()).and_then(|package| server_in(&package))
}

/// The TypeScript that files in a folder are for: where it is installed, and
/// its version.
pub fn installed_for(dir: &Path) -> Option<(PathBuf, String)> {
    dir.ancestors().find_map(|dir| Some((dir.to_path_buf(), version_of(&package_under(dir))?)))
}

/// The one installed from here, into the folder of servers.
pub(super) fn installed_in(servers: &Path) -> Option<PathBuf> {
    server_in(&package_under(&servers.join(OURS)))
}

fn package_under(dir: &Path) -> PathBuf {
    dir.join("node_modules").join("typescript")
}

fn version_of(package: &Path) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        version: String,
    }
    let manifest = std::fs::read(package.join(MANIFEST)).ok()?;
    Some(serde_json::from_slice::<Manifest>(&manifest).ok()?.version)
}

/// The native executable of an installed package. Run itself rather than
/// through `bin/tsc`, which needs node, and which on some systems stays as a
/// parent: killing it would leave the server running.
fn server_in(package: &Path) -> Option<PathBuf> {
    if release(&version_of(package)?)? < FROM {
        return None;
    }
    let program = Path::new("node_modules")
        .join("@typescript")
        .join(format!("typescript-{}-{}", platform(), arch()))
        .join("lib")
        .join(format!("tsc{}", std::env::consts::EXE_SUFFIX));
    // Beside the real package first: pnpm links it from a store.
    let real = crate::disk::real(package).ok()?;
    real.ancestors().chain(package.ancestors()).map(|dir| dir.join(&program)).find(|path| path.is_file())
}

/// `7.1.0-beta` as `(7, 1)`.
fn release(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    Some((parts.next()??, parts.next()??))
}

/// What node calls this system.
fn platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    }
}

/// What node calls this processor.
fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        arch => arch,
    }
}

/// A package tree as npm leaves one, for the tests.
#[cfg(test)]
pub fn pretend(dir: &Path, version: &str) -> std::io::Result<PathBuf> {
    let package = package_under(dir);
    std::fs::create_dir_all(&package)?;
    std::fs::write(package.join(MANIFEST), serde_json::json!({ "version": version }).to_string())?;
    let lib = dir.join(format!("node_modules/@typescript/typescript-{}-{}/lib", platform(), arch()));
    std::fs::create_dir_all(&lib)?;
    let program = lib.join(format!("tsc{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&program, "")?;
    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_is_read_from_a_version() {
        assert_eq!(release("7.1.2"), Some((7, 1)));
        assert_eq!(release("7.1.0-beta"), Some((7, 1)));
        assert_eq!(release("10.0.0"), Some((10, 0)));
        assert_eq!(release("next"), None);
        assert!(release("6.9.3") < Some(FROM) && release("10.0.0") > Some(FROM));
    }

    /// The install row spells the folder and the release for itself.
    #[test]
    fn what_is_installed_is_what_is_looked_for() {
        use crate::workers::lsp::registry::{candidates, Found};
        let row = candidates(crate::syntax::Language::TypeScript).iter().find(|known| known.found == Found::Typescript).expect("a row");
        let argv = row.install[0].argv;
        assert!(argv.contains(&format!("{{root}}/{OURS}").as_str()), "{argv:?}");
        assert!(argv.contains(&"{native_typescript_server}"), "{argv:?}");
        assert_eq!(crate::user::external::External::default().native_typescript_server, format!("typescript@^{}.{}", FROM.0, FROM.1));
    }

    #[test]
    fn the_nearest_package_is_the_projects_answer() {
        let root = crate::testing::temp_root().join("murci-typescript-of");
        let new = pretend(&root, "7.1.2").expect("write");
        pretend(&root.join("old"), "6.0.3").expect("write");
        assert_eq!(of_project(&root.join("src/deep")), Some(new));
        assert_eq!(of_project(&root.join("old/src")), None);
    }

    /// The package is a link into a store, and what it needs is beside it there.
    #[cfg(unix)]
    #[test]
    fn a_linked_package_is_followed() {
        let root = crate::testing::temp_root().join("murci-typescript-linked");
        let store = root.join("store");
        let program = pretend(&store, "7.1.2").expect("write");
        let project = root.join("project");
        std::fs::create_dir_all(project.join("node_modules")).expect("write");
        let link = package_under(&project);
        if !link.exists() {
            std::os::unix::fs::symlink(package_under(&store), &link).expect("link");
        }
        let found = of_project(&project).expect("found");
        assert_eq!(found, crate::disk::real(&program).expect("real"));
    }
}
