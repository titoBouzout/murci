//! Finding a TypeScript that is its own language server: from 7 on the package
//! is a native `tsc`, and `tsc --lsp` is the server.

use serde_json::{json, Value};
use std::borrow::Cow;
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
    command == "typescript-language-server" && logged.contains("[tsserver] Exited")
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

/// Vue's server, by its name.
pub(super) const VUE: &str = "vue-language-server";

/// How the id of a question that Vue's server has for TypeScript's starts: what
/// follows is its own.
pub(super) const FOR_VUE: &str = "vue:";

/// Whether a server of TypeScript answers those.
pub(super) fn takes_vue(command: &str) -> bool {
    matches!(command, "typescript-language-server" | "vtsls")
}

/// Whether Vue is among what a project depends on: by its manifest, or by what
/// is installed there where that only gathers the packages that have their own.
pub(super) fn uses_vue(root: &Path) -> bool {
    let package = std::fs::read(root.join("package.json")).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    let depends = |on: &str| ["dependencies", "devDependencies"].iter().any(|kind| package.as_ref().is_some_and(|package| package[kind].get(on).is_some()));
    let installed = || [root.join("node_modules"), root.join("node_modules").join(".pnpm").join("node_modules")].iter().any(|dir| dir.join("vue").is_dir());
    let gathers = || package.as_ref().is_some_and(|package| package.get("workspaces").is_some()) || root.join("pnpm-workspace.yaml").is_file();
    depends("vue") || depends("nuxt") || gathers() && installed()
}

/// The package Vue's server is in, whoever installed it. npm leaves a link to
/// what is in it, except on Windows, where the packages are beside that.
pub(super) fn vue_server() -> Option<PathBuf> {
    const PACKAGE: &str = "@vue/language-server";
    let program = Some(PathBuf::from(super::registry::resolve(VUE))).filter(|path| path.is_absolute()).or_else(|| crate::workers::program::on_path(VUE))?;
    let inside = crate::disk::real(&program).ok()?;
    inside.ancestors().find(|dir| dir.ends_with(PACKAGE)).map(Path::to_path_buf).or_else(|| Some(program.parent()?.join("node_modules").join(PACKAGE)).filter(|dir| dir.is_dir()))
}

/// What a server is told as it starts, with the places filled in that only the
/// machine and the project know: `{typescript}` is the project's, or ours.
pub(super) fn placed(mut options: Value, command: &str, root: Option<&Path>, servers: Option<&Path>, vue: Option<&Path>) -> Value {
    fn fill(value: &mut Value, with: &dyn Fn() -> Option<String>) {
        match value {
            Value::String(text) if text.contains(PLACE) => {
                if let Some(place) = with() {
                    *text = text.replace(PLACE, &place);
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| fill(item, with)),
            Value::Object(fields) => fields.values_mut().for_each(|field| fill(field, with)),
            _ => {}
        }
    }
    const PLACE: &str = "{typescript}";
    fill(&mut options, &|| {
        // A native one has no library for a server to load.
        let theirs = root.and_then(installed_for).map(|(dir, _)| dir).filter(|dir| package_under(dir).join("lib").join("typescript.js").is_file());
        let ours = || servers.map(|servers| if cfg!(windows) { servers.to_path_buf() } else { servers.join("lib") });
        theirs.or_else(ours).map(|dir| package_under(&dir).to_string_lossy().into_owned())
    });
    // Only this one takes it here; the other has a setting: see `settings`.
    if let Some(vue) = vue.filter(|_| command == "typescript-language-server") {
        if options.is_null() {
            options = json!({});
        }
        if let Some(options) = options.as_object_mut()
            && let Some(plugins) = options.entry("plugins").or_insert_with(|| json!([])).as_array_mut()
        {
            plugins.push(plugin(vue));
        }
    }
    options
}

/// What of Vue's server TypeScript's has in itself.
fn plugin(vue: &Path) -> Value {
    json!({ "name": "@vue/typescript-plugin", "location": vue, "languages": ["vue"], "configNamespace": "typescript" })
}

/// What a server is configured with, and that of Vue for the one that is told it there.
pub(super) fn settings<'a>(said: Option<&'a Value>, command: &str, vue: Option<&Path>) -> Option<Cow<'a, Value>> {
    let Some(vue) = vue.filter(|_| command == "vtsls") else { return said.map(Cow::Borrowed) };
    let mut settings = said.cloned().unwrap_or_else(|| json!({}));
    let mut at = &mut settings;
    for part in ["vtsls", "tsserver", "globalPlugins"] {
        // Written as something else by hand, it is theirs as it is.
        let Some(fields) = at.as_object_mut() else { return Some(Cow::Owned(settings)) };
        at = fields.entry(part).or_insert_with(|| if part == "globalPlugins" { json!([]) } else { json!({}) });
    }
    if let Some(plugins) = at.as_array_mut() {
        plugins.push(plugin(vue));
    }
    Some(Cow::Owned(settings))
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
        use crate::workers::lsp::known::{candidates, Found};
        let row = candidates(crate::syntax::Language::TypeScript).iter().find(|known| known.found == Found::Typescript).expect("a row");
        let argv = row.install[0].argv;
        assert!(argv.contains(&format!("{{root}}/{OURS}").as_str()), "{argv:?}");
        assert!(argv.contains(&"{native_typescript_server}"), "{argv:?}");
        assert_eq!(crate::user::external::External::default().native_typescript_server, format!("typescript@^{}.{}", FROM.0, FROM.1));
    }

    /// The project's TypeScript goes before ours where a server asks which.
    #[test]
    fn what_a_server_is_told_has_its_places_filled_in() {
        let root = crate::testing::temp_root().join("murci-typescript-placed");
        let (project, servers) = (root.join("project"), root.join("servers"));
        let package = package_under(&project);
        std::fs::create_dir_all(package.join("lib")).expect("a folder");
        let asked = || json!({ "typescript": { "tsdk": "{typescript}/lib" } });
        let told = |root: &Path| placed(asked(), "astro-ls", Some(root), Some(&servers), None)["typescript"]["tsdk"].as_str().map(PathBuf::from);
        let ours = if cfg!(windows) { servers.clone() } else { servers.join("lib") };
        assert_eq!(told(&project), Some(package_under(&ours).join("lib")));
        std::fs::write(package.join(MANIFEST), r#"{ "version": "5.9.0" }"#).expect("a manifest");
        assert_eq!(told(&project), Some(package_under(&ours).join("lib")), "nothing in it to load");
        std::fs::write(package.join("lib").join("typescript.js"), "").expect("a library");
        assert_eq!(told(&project), Some(package.join("lib")));

        let vue = Path::new("vue");
        let plugins = placed(Value::Null, "typescript-language-server", None, None, Some(vue))["plugins"].clone();
        assert_eq!(plugins[0]["name"], "@vue/typescript-plugin");
        assert!(placed(Value::Null, "gopls", None, None, Some(vue)).is_null());

        std::fs::write(project.join(MANIFEST), r#"{ "devDependencies": { "vue": "^3" } }"#).expect("a manifest");
        assert!(uses_vue(&project) && !uses_vue(&root));
        // Something else's own, unless the project is of several packages.
        std::fs::create_dir_all(project.join("node_modules").join("vue")).expect("a folder");
        for (manifest, is_used) in [(r#"{ "dependencies": { "react": "^19" } }"#, false), (r#"{ "workspaces": ["packages/*"] }"#, true)] {
            std::fs::write(project.join(MANIFEST), manifest).expect("a manifest");
            assert_eq!(uses_vue(&project), is_used, "{manifest}");
        }

        let plugins = |said: Option<Value>, command: &str| settings(said.as_ref(), command, Some(vue)).map(|said| said["vtsls"]["tsserver"]["globalPlugins"].clone());
        assert_eq!(plugins(None, "vtsls").expect("told")[0]["name"], "@vue/typescript-plugin");
        let own = json!({ "vtsls": { "tsserver": { "globalPlugins": [{ "name": "mine" }] } } });
        assert_eq!(plugins(Some(own), "vtsls").expect("told").as_array().map(Vec::len), Some(2));
        assert!(plugins(None, "gopls").is_none());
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
