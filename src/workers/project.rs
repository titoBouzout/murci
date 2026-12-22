//! Which project a file is in, by the files a project is known by: what a
//! language server is rooted at, however many projects one folder on the
//! sidebar holds. Asks the disk, so only on a worker.
//!
//! Where it is not clear, two rather than one: a server more is memory, and one
//! server for two projects is wrong answers.

use std::path::{Component, Path, PathBuf};
use crate::syntax::Language;
use super::lsp::typescript;

/// Something in a folder that says a project starts there.
enum Mark {
    Named(&'static str),
    /// Anything whose name ends like this.
    Ending(&'static str),
    /// Only when what is in it says so.
    Saying(&'static str, fn(&str) -> bool),
}

/// Marks as good as each other.
struct Tier {
    marks: &'static [Mark],
    /// The outermost folder that has one, where a project's parts have it too.
    outermost: bool,
}

const fn nearest(marks: &'static [Mark]) -> Tier {
    Tier { marks, outermost: false }
}

use Mark::{Ending, Named, Saying};

/// What marks a project in a language, best first. Empty for the languages
/// whose servers read a file at a time: one of those is enough for a folder.
fn tiers(language: Language) -> &'static [Tier] {
    match language {
        // What is installed together is one project; without that, a package.
        Language::JavaScript | Language::TypeScript | Language::Tsx => const {
            &[
                nearest(&[
                    Named("package-lock.json"),
                    Named("npm-shrinkwrap.json"),
                    Named("yarn.lock"),
                    Named("pnpm-lock.yaml"),
                    Named("pnpm-workspace.yaml"),
                    Named("bun.lock"),
                    Named("bun.lockb"),
                    Named("deno.lock"),
                    Saying("package.json", has_workspaces),
                ]),
                nearest(&[Saying("package.json", is_a_package), Named("deno.json"), Named("deno.jsonc")]),
                nearest(&[Named("tsconfig.json"), Named("jsconfig.json")]),
                nearest(&[Named(".git")]),
            ]
        },
        Language::Rust => const {
            &[nearest(&[Named("Cargo.lock"), Saying("Cargo.toml", is_a_workspace)]), nearest(&[Named("Cargo.toml"), Named("rust-project.json")])]
        },
        Language::Go => const { &[nearest(&[Named("go.work")]), nearest(&[Named("go.mod")])] },
        Language::Python => const {
            &[
                nearest(&[Named("uv.lock"), Named("poetry.lock"), Named("pdm.lock"), Named("Pipfile")]),
                nearest(&[Named("pyrightconfig.json"), Named("pyproject.toml"), Named("setup.py"), Named("setup.cfg")]),
                nearest(&[Named("requirements.txt"), Named(".venv")]),
                nearest(&[Named(".git")]),
            ]
        },
        Language::C | Language::Cpp => const {
            &[nearest(&[Named("compile_commands.json"), Named("compile_flags.txt"), Named(".clangd")]), nearest(&[Named(".git")])]
        },
        // A module of a build has the same files the whole of it does.
        Language::Java => const {
            &[
                nearest(&[Named("settings.gradle"), Named("settings.gradle.kts")]),
                Tier { marks: &[Named("pom.xml"), Named("build.gradle"), Named("build.gradle.kts")], outermost: true },
                nearest(&[Named(".git")]),
            ]
        },
        Language::CSharp => const { &[nearest(&[Ending(".sln"), Ending(".slnx")]), nearest(&[Named(".git")]), nearest(&[Ending(".csproj")])] },
        Language::Ruby => const { &[nearest(&[Named("Gemfile.lock"), Named("Gemfile")]), nearest(&[Named(".git")])] },
        Language::Php => const { &[nearest(&[Named("composer.json")]), nearest(&[Named(".git")])] },
        Language::Lua => const { &[nearest(&[Named(".luarc.json"), Named(".luarc.jsonc")]), nearest(&[Named(".git")])] },
        // One for a whole folder otherwise, and notes link across repositories.
        Language::Markdown => const { &[nearest(&[Named(".marksman.toml")])] },
        Language::PlainText | Language::Json | Language::Toml | Language::Html | Language::Css | Language::Bash | Language::Yaml => &[],
    }
}

/// Whether there is anything to look for: `false` is an answer of "none"
/// without asking the disk.
pub fn has_marks(language: Language) -> bool {
    !tiers(language).is_empty()
}

/// Whether a file of this name coming, going or changing may move the project a
/// file is in. `node_modules` too: it is where the TypeScript of one is.
pub fn is_mark(name: &str) -> bool {
    name == "node_modules"
        || Language::ALL.iter().flat_map(|language| tiers(*language)).flat_map(|tier| tier.marks).any(|mark| match mark {
            Named(mark) | Saying(mark, _) => *mark == name,
            Ending(end) => name.ends_with(end),
        })
}

/// The folders dependencies are installed in, whose packages have the marks of
/// projects and are none of the user's.
const INSTALLED: &[&str] = &["node_modules", "site-packages"];

/// Whether a file is a dependency's.
pub fn is_installed(path: &Path) -> bool {
    path.components().any(installed)
}

fn installed(part: Component) -> bool {
    part.as_os_str().to_str().is_some_and(|part| INSTALLED.contains(&part))
}

/// The project a file is in, or `None` where nothing says there is one.
pub fn of(file: &Path, language: Language) -> Option<PathBuf> {
    // A dependency is in the project it was installed for.
    let own: PathBuf = file.parent()?.components().take_while(|part| !installed(*part)).collect();
    // Never above its repository, or a stray mark higher up would make one
    // project of every repository there. Nor home, nor the root of a disk.
    let mut inside: Vec<&Path> = Vec::new();
    for dir in own.ancestors().take_while(|dir| crate::state::worth_showing(dir)) {
        inside.push(dir);
        if dir.join(".git").exists() {
            break;
        }
    }
    let root = tiers(language).iter().find_map(|tier| {
        let marked = |dir: &&&Path| tier.marks.iter().any(|mark| mark.is_in(dir));
        match tier.outermost {
            true => inside.iter().rev().find(marked),
            false => inside.iter().find(marked),
        }
    })?;
    // A part with a TypeScript of its own is served by that one, so apart.
    if matches!(language, Language::JavaScript | Language::TypeScript | Language::Tsx)
        && let Some((dir, version)) = typescript::installed_for(&own)
        && dir != *root
        && dir.starts_with(root)
        && typescript::installed_for(root).is_none_or(|(_, theirs)| theirs != version)
    {
        return Some(dir);
    }
    Some(root.to_path_buf())
}

impl Mark {
    fn is_in(&self, dir: &Path) -> bool {
        match self {
            Named(name) => dir.join(name).exists(),
            Ending(end) => std::fs::read_dir(dir)
                .is_ok_and(|names| names.flatten().any(|entry| entry.file_name().to_string_lossy().ends_with(end))),
            Saying(name, says) => std::fs::read_to_string(dir.join(name)).is_ok_and(|text| says(&text)),
        }
    }
}

fn package_with(text: &str, fields: &[&str]) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|package| fields.iter().any(|field| package.get(field).is_some()))
}

fn has_workspaces(text: &str) -> bool {
    package_with(text, &["workspaces"])
}

/// Not one that is there only to say how the files beside it are modules.
fn is_a_package(text: &str) -> bool {
    package_with(text, &["name", "scripts", "dependencies", "devDependencies"])
}

fn is_a_workspace(text: &str) -> bool {
    text.lines().map(str::trim_start).any(|line| line.starts_with("[workspace]") || line.starts_with("[workspace."))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree of files under a repository, so nothing above it is looked at.
    fn tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = crate::testing::temp_root().join(name);
        for (file, text) in files.iter().chain(&[(".git/HEAD", "")]) {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().expect("in a folder")).expect("write");
            std::fs::write(path, text).expect("write");
        }
        root
    }

    const PACKAGE: &str = r#"{"name":"x"}"#;

    /// One folder with projects that have nothing to do with each other.
    #[test]
    fn each_project_in_a_folder_is_its_own() {
        let root = tree("project-mixed", &[
            ("web/package.json", PACKAGE),
            ("api/package.json", PACKAGE),
            ("app/Cargo.toml", "[package]\n"),
        ]);
        assert_eq!(of(&root.join("web/src/a.ts"), Language::TypeScript), Some(root.join("web")));
        assert_eq!(of(&root.join("api/a.js"), Language::JavaScript), Some(root.join("api")));
        assert_eq!(of(&root.join("app/src/main.rs"), Language::Rust), Some(root.join("app")));
        // Another language's project is not this one's.
        assert_eq!(of(&root.join("app/tool.js"), Language::JavaScript), Some(root.clone()));
        assert_eq!(of(&root.join("web/a.css"), Language::Css), None);
    }

    /// A stray lock above them does not make one project of two repositories.
    #[test]
    fn a_project_ends_at_its_repository() {
        let root = tree("project-bound", &[
            ("package-lock.json", "{}"),
            ("one/.git/HEAD", ""),
            ("one/package.json", PACKAGE),
            ("two/package.json", PACKAGE),
        ]);
        assert_eq!(of(&root.join("one/a.ts"), Language::TypeScript), Some(root.join("one")));
        assert_eq!(of(&root.join("two/a.ts"), Language::TypeScript), Some(root.clone()));
    }

    /// What is installed or built together is one, from any part of it.
    #[test]
    fn the_parts_of_a_workspace_share_it() {
        let root = tree("project-parts", &[
            ("js/package.json", r#"{"workspaces":["packages/*"]}"#),
            ("js/packages/a/package.json", PACKAGE),
            ("js/packages/a/esm/package.json", r#"{"type":"module"}"#),
            ("rs/Cargo.toml", "[workspace]\nmembers = []\n"),
            ("rs/a/Cargo.toml", "[package]\n"),
            ("lone/package.json", PACKAGE),
            ("lone/esm/package.json", r#"{"type":"module"}"#),
            ("java/pom.xml", ""),
            ("java/part/pom.xml", ""),
            ("cs/All.sln", ""),
            ("cs/part/Part.csproj", ""),
        ]);
        assert_eq!(of(&root.join("js/packages/a/x.ts"), Language::TypeScript), Some(root.join("js")));
        assert_eq!(of(&root.join("rs/a/src/lib.rs"), Language::Rust), Some(root.join("rs")));
        assert_eq!(of(&root.join("lone/esm/x.js"), Language::JavaScript), Some(root.join("lone")));
        assert_eq!(of(&root.join("java/part/X.java"), Language::Java), Some(root.join("java")));
        assert_eq!(of(&root.join("cs/part/X.cs"), Language::CSharp), Some(root.join("cs")));
    }

    #[test]
    fn a_dependency_is_in_the_project_it_was_installed_for() {
        let root = tree("project-installed", &[
            ("web/package.json", PACKAGE),
            ("web/node_modules/dep/package.json", PACKAGE),
        ]);
        let dep = root.join("web/node_modules/dep/index.d.ts");
        assert!(is_installed(&dep));
        assert_eq!(of(&dep, Language::TypeScript), Some(root.join("web")));
    }

    /// A part with another TypeScript than the whole is not served by the
    /// whole's; one with the same is.
    #[test]
    fn a_part_with_its_own_typescript_is_apart() {
        let root = tree("project-versions", &[("pnpm-lock.yaml", ""), ("same/package.json", PACKAGE), ("old/package.json", PACKAGE)]);
        for (part, version) in [("", "7.1.2"), ("same", "7.1.2"), ("old", "5.9.3")] {
            typescript::pretend(&root.join(part), version).expect("write");
        }
        assert_eq!(of(&root.join("same/a.ts"), Language::TypeScript), Some(root.clone()));
        assert_eq!(of(&root.join("old/src/a.ts"), Language::TypeScript), Some(root.join("old")));
        assert_eq!(of(&root.join("old/node_modules/x/a.d.ts"), Language::TypeScript), Some(root.join("old")));
    }

    #[test]
    fn the_names_that_move_a_project_are_known() {
        for name in ["package.json", "Cargo.lock", "node_modules", ".git", "All.sln"] {
            assert!(is_mark(name), "{name}");
        }
        assert!(!is_mark("main.rs"));
    }
}
