//! Which project a file is in, by the files a project is known by: what a
//! language server is rooted at, however many projects one folder on the
//! sidebar holds. Asks the disk, so only on a worker.
//!
//! Where it is not clear, two rather than one: a server more is memory, and one
//! server for two projects is wrong answers.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use crate::syntax::Language;
use super::lsp::{typescript, Beside, Touch, BESIDE};

/// Something in a folder that says a project starts there, or what it uses.
#[derive(Clone, Copy)]
pub enum Mark {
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
        Language::JavaScript
        | Language::TypeScript
        | Language::Tsx
        | Language::Vue
        | Language::Svelte
        | Language::Astro
        | Language::Mdx
        | Language::Handlebars => const {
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
        Language::C | Language::Cpp | Language::ObjectiveC | Language::ObjectiveCpp => const {
            &[nearest(&[Named("compile_commands.json"), Named("compile_flags.txt"), Named(".clangd")]), nearest(&[Named(".git")])]
        },
        // A module of a build has the same files the whole of it does.
        Language::Java | Language::Kotlin | Language::Groovy => const {
            &[
                nearest(&[Named("settings.gradle"), Named("settings.gradle.kts")]),
                Tier { marks: &[Named("pom.xml"), Named("build.gradle"), Named("build.gradle.kts")], outermost: true },
                nearest(&[Named(".git")]),
            ]
        },
        Language::CSharp | Language::FSharp => const { &[nearest(&[Ending(".sln"), Ending(".slnx")]), nearest(&[Named(".git")]), nearest(&[Ending(".csproj"), Ending(".fsproj")])] },
        Language::Ruby => const { &[nearest(&[Named("Gemfile.lock"), Named("Gemfile")]), nearest(&[Named(".git")])] },
        Language::Php => const { &[nearest(&[Named("composer.json")]), nearest(&[Named(".git")])] },
        Language::Lua => const { &[nearest(&[Named(".luarc.json"), Named(".luarc.jsonc")]), nearest(&[Named(".git")])] },
        // One for a whole folder otherwise, and notes link across repositories.
        Language::Markdown => const { &[nearest(&[Named(".marksman.toml")])] },
        Language::Cmake => const { &[nearest(&[Named("CMakePresets.json")]), nearest(&[Named(".git")])] },
        Language::Zig => const { &[nearest(&[Named("build.zig")]), nearest(&[Named(".git")])] },
        Language::D => const { &[nearest(&[Named("dub.json"), Named("dub.sdl")]), nearest(&[Named(".git")])] },
        Language::Odin => const { &[nearest(&[Named("ols.json")]), nearest(&[Named(".git")])] },
        Language::Nim => const { &[nearest(&[Ending(".nimble")]), nearest(&[Named(".git")])] },
        Language::Crystal => const { &[nearest(&[Named("shard.yml")]), nearest(&[Named(".git")])] },
        Language::Gleam => const { &[nearest(&[Named("gleam.toml")]), nearest(&[Named(".git")])] },
        Language::Vala => const { &[nearest(&[Named("meson.build")]), nearest(&[Named(".git")])] },
        Language::Pony => const { &[nearest(&[Named("corral.json")]), nearest(&[Named(".git")])] },
        Language::Haxe => const { &[nearest(&[Ending(".hxml")]), nearest(&[Named(".git")])] },
        Language::Scala => const { &[nearest(&[Named("build.sbt"), Named("build.mill"), Named("build.sc")]), nearest(&[Named(".git")])] },
        Language::Apex => const { &[nearest(&[Named("sfdx-project.json")]), nearest(&[Named(".git")])] },
        Language::Clojure | Language::ClojureScript => const { &[nearest(&[Named("deps.edn"), Named("project.clj"), Named("shadow-cljs.edn"), Named("bb.edn")]), nearest(&[Named(".git")])] },
        Language::Luau => const { &[nearest(&[Named("default.project.json"), Named(".luaurc")]), nearest(&[Named(".git")])] },
        Language::Teal => const { &[nearest(&[Named("tlconfig.lua")]), nearest(&[Named(".git")])] },
        Language::Perl => const { &[nearest(&[Named("cpanfile"), Named("Makefile.PL"), Named("Build.PL")]), nearest(&[Named(".git")])] },
        Language::R => const { &[nearest(&[Named("DESCRIPTION"), Ending(".Rproj")]), nearest(&[Named(".git")])] },
        Language::Julia => const { &[nearest(&[Named("Project.toml"), Named("JuliaProject.toml")]), nearest(&[Named(".git")])] },
        Language::Swift => const { &[nearest(&[Named("Package.swift"), Named("buildServer.json"), Named("compile_commands.json")]), nearest(&[Named(".git")])] },
        Language::Dart => const { &[nearest(&[Named("pubspec.yaml")]), nearest(&[Named(".git")])] },
        Language::Erlang => const { &[nearest(&[Named("rebar.config"), Named("erlang.mk")]), nearest(&[Named(".git")])] },
        Language::Elm => const { &[nearest(&[Named("elm.json")]), nearest(&[Named(".git")])] },
        Language::Haskell | Language::Cabal => const { &[nearest(&[Named("hie.yaml"), Named("cabal.project"), Named("stack.yaml"), Ending(".cabal"), Named("package.yaml")]), nearest(&[Named(".git")])] },
        Language::OCaml => const { &[nearest(&[Named("dune-workspace"), Named("dune-project"), Ending(".opam")]), nearest(&[Named(".git")])] },
        Language::PureScript => const { &[nearest(&[Named("spago.yaml"), Named("spago.dhall")]), nearest(&[Named(".git")])] },
        Language::ReScript => const { &[nearest(&[Named("rescript.json"), Named("bsconfig.json")]), nearest(&[Named(".git")])] },
        Language::Rocq => const { &[nearest(&[Named("_RocqProject"), Named("_CoqProject")]), nearest(&[Named(".git")])] },
        Language::Sml => const { &[nearest(&[Named("millet.toml")]), nearest(&[Named(".git")])] },
        Language::Lean => const { &[nearest(&[Named("lakefile.toml"), Named("lakefile.lean"), Named("lean-toolchain")]), nearest(&[Named(".git")])] },
        Language::Idris => const { &[nearest(&[Ending(".ipkg")]), nearest(&[Named(".git")])] },
        Language::Helm => const { &[nearest(&[Named("Chart.yaml")]), nearest(&[Named(".git")])] },
        Language::Bicep | Language::Bicepparam => const { &[nearest(&[Named("bicepconfig.json")]), nearest(&[Named(".git")])] },
        Language::Pkl => const { &[nearest(&[Named("PklProject")]), nearest(&[Named(".git")])] },
        Language::Terraform => const { &[nearest(&[Named(".terraform"), Named(".terraform.lock.hcl")]), nearest(&[Named(".git")])] },
        Language::Nix => const { &[nearest(&[Named("flake.nix")]), nearest(&[Named(".git")])] },
        Language::Puppet => const { &[nearest(&[Named("metadata.json")]), nearest(&[Named(".git")])] },
        Language::Cue => const { &[nearest(&[Named("cue.mod")]), nearest(&[Named(".git")])] },
        Language::Rego => const { &[nearest(&[Named(".regal")]), nearest(&[Named(".git")])] },
        Language::GraphQl => const { &[nearest(&[Named("graphql.config.json"), Named("graphql.config.js"), Named("graphql.config.ts"), Named("graphql.config.yml"), Named("graphql.config.yaml"), Named(".graphqlrc"), Named(".graphqlrc.json"), Named(".graphqlrc.yml"), Named(".graphqlrc.yaml")]), nearest(&[Named(".git")])] },
        Language::Protobuf => const { &[nearest(&[Named("buf.work.yaml"), Named("buf.yaml")]), nearest(&[Named(".git")])] },
        Language::Smithy => const { &[nearest(&[Named("smithy-build.json")]), nearest(&[Named(".git")])] },
        Language::PostgreSql => const { &[nearest(&[Named("postgres-language-server.jsonc")]), nearest(&[Named(".git")])] },
        Language::Typst => const { &[nearest(&[Named("typst.toml")]), nearest(&[Named(".git")])] },
        Language::Restructuredtext => const { &[nearest(&[Named("conf.py")]), nearest(&[Named(".git")])] },
        Language::GdScript => const { &[nearest(&[Named("project.godot")]), nearest(&[Named(".git")])] },
        Language::Qml => const { &[nearest(&[Named(".qmlls.ini")]), nearest(&[Named(".git")])] },
        Language::Verilog | Language::SystemVerilog => const { &[nearest(&[Named("verible.filelist"), Named(".svls.toml")]), nearest(&[Named(".git")])] },
        Language::Vhdl => const { &[nearest(&[Named("vhdl_ls.toml")]), nearest(&[Named(".git")])] },
        Language::Fortran | Language::FortranFixed => const { &[nearest(&[Named(".fortls"), Named(".fortlsrc"), Named("fpm.toml")]), nearest(&[Named(".git")])] },
        Language::Ada => const { &[nearest(&[Named("alire.toml"), Ending(".gpr")]), nearest(&[Named(".git")])] },
        Language::Assembly | Language::ArmAssembly => const { &[nearest(&[Named(".asm-lsp.toml")]), nearest(&[Named(".git")])] },
        Language::Solidity => const { &[nearest(&[Named("hardhat.config.ts"), Named("hardhat.config.js"), Named("foundry.toml")]), nearest(&[Named(".git")])] },
        Language::RobotFramework => const { &[nearest(&[Named("robot.toml")]), nearest(&[Named(".git")])] },
        Language::Starlark => const { &[nearest(&[Named("MODULE.bazel"), Named("WORKSPACE"), Named("WORKSPACE.bazel")]), nearest(&[Named(".git")])] },
        // An umbrella's parts have what the whole of it does.
        Language::Elixir | Language::Eex => const { &[Tier { marks: &[Named("mix.exs")], outermost: true }, nearest(&[Named(".git")])] },
        Language::Latex | Language::Bibtex | Language::Twig | Language::Erb | Language::Gherkin | Language::Glsl | Language::Hlsl | Language::Slang | Language::Wgsl | Language::Slint => {
            const { &[nearest(&[Named(".git")])] }
        }
        _ => &[],
    }
}

/// Whether there is anything to look for: `false` is an answer of "none"
/// without asking the disk.
pub fn has_marks(language: Language) -> bool {
    !tiers(language).is_empty() || beside(language).next().is_some()
}

fn beside(language: Language) -> impl Iterator<Item = &'static Beside> {
    BESIDE.iter().filter(move |beside| beside.languages.contains(&language))
}

/// The servers beside the main one that a project in these folders is set up for.
pub fn set_up_for(inside: &[PathBuf], language: Language) -> Vec<&'static str> {
    let uses = |beside: &&Beside| inside.iter().any(|dir| beside.marks.iter().any(|mark| mark.is_in(dir)));
    beside(language).filter(uses).map(|beside| beside.known.command).collect()
}

/// What says which project a file of a language is in, and what it uses.
fn marks(language: Language) -> impl Iterator<Item = &'static Mark> {
    tiers(language).iter().flat_map(|tier| tier.marks).chain(beside(language).flat_map(|beside| beside.marks))
}

/// Where the TypeScript of a project is.
const PACKAGES: &str = "node_modules";

fn has_packages(language: Language) -> bool {
    language.is_script() || language == Language::Vue
}

/// Whether what happened to a file may move the project of those under its
/// folder, in one language. One that says it by its name alone is only there or not.
pub fn is_moved_by(language: Language, path: &Path, touch: Touch) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else { return false };
    let came_or_went = touch != Touch::Changed;
    // A lock file is written again with what is installed, its TypeScript too.
    let is_installed_by = has_packages(language);
    came_or_went && name == PACKAGES && is_installed_by
        || marks(language).any(|mark| match mark {
            Named(mark) => (came_or_went || is_installed_by) && *mark == name,
            Ending(end) => came_or_went && name.ends_with(end),
            Saying(mark, _) => *mark == name,
        })
}

/// Whether a file of this name may move the project of any file.
pub fn is_mark(name: &str) -> bool {
    static MARKS: std::sync::LazyLock<(HashSet<&str>, HashSet<&str>)> = std::sync::LazyLock::new(|| {
        let (mut names, mut ends) = (HashSet::from([PACKAGES]), HashSet::new());
        for mark in Language::ALL.iter().flat_map(|language| marks(*language)) {
            match mark {
                Named(name) | Saying(name, _) => names.insert(*name),
                Ending(end) => ends.insert(*end),
            };
        }
        (names, ends)
    });
    let (names, ends) = &*MARKS;
    names.contains(name) || ends.iter().any(|end| name.ends_with(end))
}

/// The folders dependencies are installed in, whose packages have the marks of
/// projects and are none of the user's.
const INSTALLED: &[&str] = &[PACKAGES, "site-packages"];

/// Whether a file is a dependency's.
pub fn is_installed(path: &Path) -> bool {
    path.components().any(installed)
}

fn installed(part: Component) -> bool {
    part.as_os_str().to_str().is_some_and(|part| INSTALLED.contains(&part))
}

/// A folder as part of a project: a dependency is in the one it was installed for.
fn own_folder(folder: &Path) -> PathBuf {
    folder.components().take_while(|part| !installed(*part)).collect()
}

/// The folders the project of the files in one may start in, its own first: never above its
/// repository, or a stray mark higher up would make one project of every
/// repository there. Nor home, nor the root of a disk.
pub fn inside(folder: &Path) -> Vec<PathBuf> {
    let mut inside: Vec<PathBuf> = Vec::new();
    for dir in own_folder(folder).ancestors().take_while(|dir| crate::state::worth_showing(dir)) {
        inside.push(dir.to_path_buf());
        if dir.join(".git").exists() {
            break;
        }
    }
    inside
}

/// Those of [`inside`] to follow: as far as the disk the files are on goes. Above
/// it is another, which may not answer, and has other things to tell.
pub fn followed(inside: &[PathBuf]) -> Vec<PathBuf> {
    #[cfg(unix)]
    let disk_of = |dir: &PathBuf| std::fs::metadata(dir).ok().map(|meta| std::os::unix::fs::MetadataExt::dev(&meta));
    // Every disk has a name of its own there, and what is above it is nothing.
    #[cfg(not(unix))]
    let disk_of = |_: &PathBuf| Option::<u64>::None;
    let own = inside.iter().find_map(disk_of);
    inside.iter().take_while(|dir| disk_of(dir).is_none_or(|disk| Some(disk) == own)).cloned().collect()
}

/// The project starting in one of these folders, which are those of [`inside`],
/// or `None` where nothing says there is one.
pub fn of(inside: &[PathBuf], language: Language) -> Option<PathBuf> {
    let root = tiers(language).iter().find_map(|tier| {
        let marked = |dir: &&PathBuf| tier.marks.iter().any(|mark| mark.is_in(dir));
        match tier.outermost {
            true => inside.iter().rev().find(marked),
            false => inside.iter().find(marked),
        }
    })?;
    // A part with a TypeScript of its own is served by that one, so apart.
    if has_packages(language)
        && let Some((dir, version)) = inside.first().and_then(|own| typescript::installed_for(own))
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
    crate::user::jsonc::from_str::<serde_json::Value>(text).is_ok_and(|package| fields.iter().any(|field| package.get(field).is_some()))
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

    fn inside_of(file: &Path) -> Vec<PathBuf> {
        inside(file.parent().unwrap())
    }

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
        assert_eq!(of(&inside_of(&root.join("web/src/a.ts")), Language::TypeScript), Some(root.join("web")));
        assert_eq!(of(&inside_of(&root.join("api/a.js")), Language::JavaScript), Some(root.join("api")));
        assert_eq!(of(&inside_of(&root.join("app/src/main.rs")), Language::Rust), Some(root.join("app")));
        // Another language's project is not this one's.
        assert_eq!(of(&inside_of(&root.join("app/tool.js")), Language::JavaScript), Some(root.clone()));
        assert_eq!(of(&inside_of(&root.join("web/a.css")), Language::Css), None);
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
        assert_eq!(of(&inside_of(&root.join("one/a.ts")), Language::TypeScript), Some(root.join("one")));
        assert_eq!(of(&inside_of(&root.join("two/a.ts")), Language::TypeScript), Some(root.clone()));
    }

    /// What is installed or built together is one, from any part of it.
    #[test]
    fn the_parts_of_a_workspace_share_it() {
        let root = tree("project-parts", &[
            ("js/package.json", "{ // ours\n\"workspaces\":[\"packages/*\",]}"),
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
        assert_eq!(of(&inside_of(&root.join("js/packages/a/x.ts")), Language::TypeScript), Some(root.join("js")));
        assert_eq!(of(&inside_of(&root.join("rs/a/src/lib.rs")), Language::Rust), Some(root.join("rs")));
        assert_eq!(of(&inside_of(&root.join("lone/esm/x.js")), Language::JavaScript), Some(root.join("lone")));
        assert_eq!(of(&inside_of(&root.join("java/part/X.java")), Language::Java), Some(root.join("java")));
        assert_eq!(of(&inside_of(&root.join("cs/part/X.cs")), Language::CSharp), Some(root.join("cs")));
    }

    #[test]
    fn a_dependency_is_in_the_project_it_was_installed_for() {
        let root = tree("project-installed", &[
            ("web/package.json", PACKAGE),
            ("web/node_modules/dep/package.json", PACKAGE),
        ]);
        let dep = root.join("web/node_modules/dep/index.d.ts");
        assert!(is_installed(&dep));
        assert_eq!(of(&inside_of(&dep), Language::TypeScript), Some(root.join("web")));
    }

    /// A part with another TypeScript than the whole is not served by the
    /// whole's; one with the same is.
    #[test]
    fn a_part_with_its_own_typescript_is_apart() {
        let root = tree("project-versions", &[("pnpm-lock.yaml", ""), ("same/package.json", PACKAGE), ("old/package.json", PACKAGE)]);
        for (part, version) in [("", "7.1.2"), ("same", "7.1.2"), ("old", "5.9.3")] {
            typescript::pretend(&root.join(part), version).expect("write");
        }
        assert_eq!(of(&inside_of(&root.join("same/a.ts")), Language::TypeScript), Some(root.clone()));
        assert_eq!(of(&inside_of(&root.join("old/src/a.ts")), Language::TypeScript), Some(root.join("old")));
        assert_eq!(of(&inside_of(&root.join("old/node_modules/x/a.d.ts")), Language::TypeScript), Some(root.join("old")));
    }

    #[test]
    fn what_a_project_is_set_up_for_is_read_from_its_files() {
        let root = tree("project-beside", &[
            ("biome.json", "{}"),
            ("py/pyproject.toml", "[project]\n"),
            ("linted/pyproject.toml", "[tool.ruff.lint]\n"),
        ]);
        assert_eq!(set_up_for(&inside_of(&root.join("web/src/a.ts")), Language::TypeScript), ["biome"]);
        assert_eq!(set_up_for(&inside_of(&root.join("py/a.py")), Language::Python), [""; 0]);
        assert_eq!(set_up_for(&inside_of(&root.join("linted/a.py")), Language::Python), ["ruff"]);
    }

    #[test]
    fn the_names_that_move_a_project_are_known() {
        for name in ["package.json", "Cargo.lock", "node_modules", ".git", "All.sln", "ruff.toml"] {
            assert!(is_mark(name), "{name}");
        }
        assert!(!is_mark("main.rs"));
    }

    /// A build that writes a lock file again moves nothing, nor does what marks
    /// another language.
    #[test]
    fn only_what_says_something_else_moves_a_project() {
        for (language, name, touch, is_moved) in [
            (Language::Rust, "Cargo.lock", Touch::Created, true),
            (Language::Rust, "Cargo.lock", Touch::Changed, false),
            (Language::Rust, "Cargo.toml", Touch::Changed, true),
            (Language::TypeScript, "Cargo.lock", Touch::Created, false),
            (Language::TypeScript, "yarn.lock", Touch::Changed, true),
            (Language::TypeScript, "node_modules", Touch::Created, true),
            (Language::Python, "node_modules", Touch::Created, false),
            (Language::CSharp, "All.sln", Touch::Deleted, true),
        ] {
            assert_eq!(is_moved_by(language, &Path::new("/p").join(name), touch), is_moved, "{language:?}, {name}, {touch:?}");
        }
    }
}
