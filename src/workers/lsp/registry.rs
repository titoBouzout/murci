//! Which server answers for a language, and how it is started.

use super::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use crate::syntax::Language;
use crate::user::external::External;
use crate::user::lsp::Lsp;
use crate::workers::project::Mark;
use crate::workers::program::{executable_in, on_path, whole, ENDINGS};


/// The plugin registry: one row per language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerSpec {
    /// What it is called wherever it is spoken of, `lsp.json` included.
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Environment the server needs to find what was installed with it — a
    /// gem's `GEM_HOME`, and nothing else so far.
    pub env: Vec<(String, String)>,
    pub found: Found,
    /// It is started in the environment of its project.
    pub python: bool,
    /// The program its install runs first; `None` where we cannot install it.
    pub installer: Option<&'static str>,
    pub first_with: &'static [&'static str],
}

/// Where a server's executable is looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// By its name: our own folders, then `PATH`.
    Named,
    /// Where `lsp.json` says it is.
    Told,
    /// In a TypeScript package new enough to have it, the project's or ours: a
    /// `tsc` on `PATH` may be of any version, and most are no server.
    Typescript,
}

/// One command of an install, with the environment it needs.
///
/// `{root}` in either stands for the editor's own server directory, and what is
/// downloaded is a name of `external.json` in braces: every install writes *there*, never
/// into a system prefix, so none of it needs root and all of it is undone by
/// deleting one folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub argv: &'static [&'static str],
    pub env: &'static [(&'static str, &'static str)],
}

/// One row of the registry: a server, how to run it, and how to get it.
pub struct Known {
    pub command: &'static str,
    /// `{workspace}` is a folder for what it keeps about the project.
    pub args: &'static [&'static str],
    /// What to run to install it into the editor's own prefix, or empty when
    /// there is no such thing — a distro package, an SDK — in which case
    /// `hint` says what to do instead. Nothing here is ever run without being
    /// asked for.
    pub install: &'static [Step],
    /// Environment the installed server needs when it runs.
    pub env: &'static [(&'static str, &'static str)],
    /// What the install needs, or how to get the server by hand.
    pub hint: &'static str,
    pub found: Found,
    pub release: Option<Release>,
    /// It goes before the others in a project that has one of these.
    pub first_with: &'static [&'static str],
}

/// Where a server that is downloaded goes.
#[derive(Clone, Copy)]
pub struct Release {
    /// Its folder under the folder of servers. Not directly in that, which is
    /// on the `PATH` of a server: a folder found there by a server's name is
    /// an error, where nothing found is one to install.
    pub folder: &'static str,
    /// Where in that the executable is. A `*` is any one folder: some are named
    /// by their version.
    pub bin: &'static str,
}

/// The `pip` in the virtualenv, by where each platform has it.
const PIP: &str = if cfg!(windows) { "{root}/venv/Scripts/pip" } else { "{root}/venv/bin/pip" };

/// What `{platform}` is in the address of each download that has one.
const PLATFORMS: &[(&str, &str)] =
    &[("clangd", CLANGD_FOR), ("lua_language_server", LUALS_FOR), ("marksman", MARKSMAN_FOR)];

const ARM: bool = cfg!(target_arch = "aarch64");
const INTEL: bool = cfg!(target_arch = "x86_64");
const LINUX: bool = cfg!(target_os = "linux");
const MAC: bool = cfg!(target_os = "macos");

/// What each project calls its build for this machine, empty where it has none.
const CLANGD_FOR: &str = if LINUX && INTEL {
    "linux"
} else if MAC {
    "mac"
} else if cfg!(windows) && INTEL {
    "windows"
} else {
    ""
};
const LUALS_FOR: &str = if LINUX && INTEL {
    "linux-x64.tar.gz"
} else if LINUX && ARM {
    "linux-arm64.tar.gz"
} else if MAC && ARM {
    "darwin-arm64.tar.gz"
} else if MAC && INTEL {
    "darwin-x64.tar.gz"
} else if cfg!(windows) && INTEL {
    "win32-x64.zip"
} else {
    ""
};
const MARKSMAN_FOR: &str = if LINUX && INTEL {
    "marksman-linux-x64"
} else if LINUX && ARM {
    "marksman-linux-arm64"
} else if MAC {
    "marksman-macos"
} else if cfg!(windows) && INTEL {
    "marksman.exe"
} else {
    ""
};

const CLANGD: Release = Release { folder: "releases/clangd", bin: "*/bin" };
const LUALS: Release = Release { folder: "releases/lua-language-server", bin: "bin" };
const MARKSMAN: Release = Release { folder: "releases/marksman", bin: "" };
const JDTLS: Release = Release { folder: "releases/jdtls", bin: "bin" };

/// Where the servers that are downloaded have their executable, under the
/// folder of servers. Asks the disk.
pub fn release_bin_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for release in [CLANGD, LUALS, MARKSMAN, JDTLS] {
        let folder = root.join(release.folder);
        match release.bin.strip_prefix("*/") {
            // One that is not there is a server that is not installed.
            Some(bin) => dirs.extend(std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|entry| entry.path().join(bin))),
            None => dirs.push(folder.join(release.bin)),
        }
    }
    dirs
}

    macro_rules! step {
        ($argv:expr) => {
            Step { argv: $argv, env: &[] }
        };
        ($argv:expr, $env:expr) => {
            Step { argv: $argv, env: $env }
        };
    }
    macro_rules! row {
        ($command:expr, $args:expr, $install:expr, $hint:expr) => {
            Known { command: $command, args: $args, install: $install, env: &[], hint: $hint, found: Found::Named, release: None, first_with: &[] }
        };
        ($command:expr, $args:expr, $install:expr, $env:expr, $hint:expr) => {
            Known { command: $command, args: $args, install: $install, env: $env, hint: $hint, found: Found::Named, release: None, first_with: &[] }
        };
    }
    // The npm packages all install the same way; so do the pip ones, into a
    // virtualenv of our own so nothing lands in the system's python.
    macro_rules! npm {
        ($($package:expr),+) => {
            &[step!(&["npm", "install", "--prefix", "{root}", "-g", $($package),+])]
        };
    }
    macro_rules! pip {
        ($package:expr) => {
            &[
                step!(&["python3", "-m", "venv", "{root}/venv"]),
                step!(&[PIP, "install", "--upgrade", $package]),
            ]
        };
    }

    // A release, downloaded and unpacked in its own folder (`Plan::folder`). The `tar` of
    // Windows and of macOS reads a zip; Linux's does not.
    macro_rules! fetch {
        ($url:expr, $to:expr) => {
            step!(&["curl", "-fsSL", "-o", $to, $url])
        };
    }
    macro_rules! release {
        ($command:expr, $args:expr, $release:expr, $install:expr, $hint:expr) => {
            Known { command: $command, args: $args, install: $install, env: &[], hint: $hint, found: Found::Named, release: Some($release), first_with: &[] }
        };
    }

/// Every server we know how to speak to for a language, best first.
///
/// A list rather than a single row because one language has several equally
/// normal servers and which one a machine has is not something the editor can
/// know: [`launch`] tries them in order and keeps the first that is actually
/// installed. Adding a language is still data, and still one row.
pub fn candidates(language: Language) -> &'static [Known] {
    match language {
        // The one exception to installing into our own prefix: a toolchain
        // component belongs to the toolchain, and rustup is already per-user.
        Language::Rust => &[row!(
            "rust-analyzer",
            &[],
            &[step!(&["rustup", "component", "add", "rust-analyzer"])],
            "needs rustup, and installs into its toolchain, not here; a Rust from your distribution has its own package of it"
        )],
        Language::Python => &[
            row!("pyright-langserver", &["--stdio"], npm!("{pyright}"), "needs npm"),
            row!("basedpyright-langserver", &["--stdio"], pip!("{basedpyright}"), "needs python3"),
            row!("ty", &["server"], pip!("{ty}"), "very fast, by the authors of ruff; needs python3"),
            row!("pyrefly", &["lsp"], pip!("{pyrefly}"), "very fast, by Meta; shows only the surest errors until a project configures it; needs python3"),
            row!("pylsp", &[], pip!("{pylsp}"), "needs python3"),
            row!("jedi-language-server", &[], pip!("{jedi_language_server}"), "needs python3"),
        ],
        // One server for the whole JavaScript family; the `languageId` we send
        // is what tells it which dialect a file is.
        Language::JavaScript | Language::TypeScript | Language::Tsx => &[
            row!(
                "typescript-language-server",
                &["--stdio"],
                npm!("{typescript_language_server}", "{typescript}"),
                "needs npm"
            ),
            // First instead where the project has one: see [`launches`].
            Known {
                command: "tsc",
                args: &["--lsp", "--stdio"],
                install: &[step!(&["npm", "install", "--prefix", "{root}/typescript", "{native_typescript_server}"])],
                env: &[],
                hint: "TypeScript's own server, from 7.1 on; needs npm",
                found: Found::Typescript,
                release: None,
                first_with: &[],
            },
            row!("vtsls", &["--stdio"], npm!("{vtsls}"), "needs npm"),
            Known {
                command: "deno",
                args: &["lsp"],
                install: &[],
                env: &[],
                hint: "install Deno from deno.land",
                found: Found::Named,
                release: None,
                first_with: &["deno.json", "deno.jsonc", "deno.lock"],
            },
        ],
        Language::Json => &[
            row!(
                "vscode-json-language-server",
                &["--stdio"],
                npm!("{vscode_servers}"),
                "needs npm"
            ),
        ],
        Language::Html => &[row!(
            "vscode-html-language-server",
            &["--stdio"],
            npm!("{vscode_servers}"),
            "needs npm"
        )],
        Language::Css => &[row!(
            "vscode-css-language-server",
            &["--stdio"],
            npm!("{vscode_servers}"),
            "needs npm"
        )],
        Language::Toml => &[
            row!("tombi", &["lsp"], npm!("{tombi}"), "needs npm"),
            row!(
                "taplo",
                &["lsp", "stdio"],
                &[step!(&["cargo", "install", "--root", "{root}", "{taplo}", "--locked"])],
                "needs cargo, and builds from source"
            ),
        ],
        Language::C | Language::Cpp => const { &[
            release!(
                "clangd",
                &[],
                CLANGD,
                if CLANGD_FOR.is_empty() {
                    &[]
                } else if LINUX {
                    &[
                        fetch!("{clangd}", "download"),
                        step!(&["unzip", "-q", "download"]),
                    ]
                } else {
                    &[
                        fetch!("{clangd}", "download"),
                        step!(&["tar", "-xf", "download"]),
                    ]
                },
                if CLANGD_FOR.is_empty() {
                    "your distribution's clang-tools-extra or clangd package"
                } else if LINUX {
                    "needs curl and unzip"
                } else {
                    "needs curl and tar"
                }
            ),
            row!("ccls", &[], &[], "your distribution's ccls package"),
        ] },
        Language::Go => &[row!(
            "gopls",
            &[],
            &[step!(
                &["go", "install", "{gopls}"],
                &[("GOBIN", "{root}/bin")]
            )],
            "needs go"
        )],
        Language::Java => &[
            release!(
                "jdtls",
                // Its own choice goes by the last name of the project's folder,
                // which two projects may share.
                &["-data", "{workspace}"],
                JDTLS,
                &[
                    // First, so that without one nothing is downloaded.
                    step!(&["java", "-version"]),
                    fetch!(
                        "{jdtls}",
                        "download"
                    ),
                    step!(&["tar", "-xf", "download"]),
                ],
                "needs Java 21 or later, python3, curl and tar"
            ),
            row!("java-language-server", &[], &[], "build it from github.com/georgewfraser/java-language-server"),
        ],
        Language::CSharp => &[
            row!(
                "csharp-ls",
                &[],
                // `install` leaves an older one that is there as it is.
                &[step!(&["dotnet", "tool", "update", "--tool-path", "{root}/bin", "{csharp_ls}"])],
                "needs the dotnet SDK"
            ),
            row!("omnisharp", &["-lsp"], &[], "install OmniSharp"),
        ],
        Language::Ruby => &[
            row!(
                "ruby-lsp",
                &[],
                &[step!(&["gem", "install", "--install-dir", "{root}/gems", "{ruby_lsp}"])],
                &[("GEM_HOME", "{root}/gems"), ("GEM_PATH", "{root}/gems")],
                "needs gem"
            ),
            row!(
                "solargraph",
                &["stdio"],
                &[step!(&["gem", "install", "--install-dir", "{root}/gems", "{solargraph}"])],
                &[("GEM_HOME", "{root}/gems"), ("GEM_PATH", "{root}/gems")],
                "needs gem"
            ),
            row!("srb", &["typecheck", "--lsp"], &[], "needs sorbet"),
        ],
        Language::Php => &[
            row!("intelephense", &["--stdio"], npm!("{intelephense}"), "needs npm"),
            row!(
                "phpactor",
                &["language-server"],
                &[],
                "install Phpactor from phpactor.readthedocs.io"
            ),
        ],
        Language::Lua => const { &[release!(
            "lua-language-server",
            &[],
            LUALS,
            if LUALS_FOR.is_empty() {
                &[]
            } else {
                &[
                    fetch!(
                        "{lua_language_server}",
                        "download"
                    ),
                    step!(&["tar", "-xf", "download"]),
                ]
            },
            if LUALS_FOR.is_empty() { "your distribution's lua-language-server package" } else { "needs curl and tar" }
        )] },
        Language::Bash => &[row!(
            "bash-language-server",
            &["start"],
            npm!("{bash_language_server}"),
            "needs npm; finds problems where shellcheck is installed"
        )],
        Language::Yaml => &[row!(
            "yaml-language-server",
            &["--stdio"],
            npm!("{yaml_language_server}"),
            "needs npm"
        )],
        Language::Markdown => const { &[release!(
            "marksman",
            &["server"],
            MARKSMAN,
            if MARKSMAN_FOR.is_empty() {
                &[]
            } else if cfg!(windows) {
                &[fetch!("{marksman}", "marksman.exe")]
            } else {
                &[fetch!("{marksman}", "marksman"), step!(&["chmod", "+x", "marksman"])]
            },
            if MARKSMAN_FOR.is_empty() { "download marksman from its releases page" } else { "needs curl" }
        )] },
        Language::PlainText | Language::Other(_) => &[],
    }
}

/// `{root}` -> the editor's own server directory.
pub(super) fn expand(text: &str) -> String {
    match crate::user::servers_dir() {
        Some(root) => text.replace("{root}", &root.to_string_lossy()),
        None => text.to_string(),
    }
}

/// A word of an install: one that is a name of `external.json` in braces is
/// what that says, for this machine.
pub(super) fn expand_word(word: &str, external: &External) -> String {
    let name = word.strip_prefix('{').and_then(|word| word.strip_suffix('}'));
    let Some((name, said)) = name.and_then(|name| Some((name, external.said(name)?))) else {
        return expand(word);
    };
    match PLATFORMS.iter().find(|(of, _)| *of == name) {
        Some((_, platform)) => said.replace("{platform}", platform),
        None => said,
    }
}

pub(super) fn expand_env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), expand(value)))
        .collect()
}

/// What a file is opened *as*, which is not always what it is.
///
/// Every JSON file this editor is likely to be pointed at has comments in it —
/// its own `settings.json`, `theme.json`, every `keymap.json`, and most of what
/// a project ships as configuration. `vscode-json-language-server` decides
/// whether `//` is an error or a comment purely from the `languageId` it was
/// handed: `"json"` means comments and trailing commas are errors, `"jsonc"`
/// means they are not. Nothing else about the two differs — JSONC is a superset
/// — so the strict reading buys nothing but a wall of squiggles on files that
/// are perfectly well formed, and every JSON file goes in as `"jsonc"`.
///
/// `lsp_id` itself stays what it is: it is also the name a markdown fence and
/// `use` in `lsp.json` go by, and neither of those is about comments.
pub(super) fn open_id(language: Language) -> &'static str {
    match language {
        Language::Json => "jsonc",
        other => other.lsp_id(),
    }
}

/// Where a server's executable actually is: what we installed for ourselves
/// first, then whatever `PATH` finds. Ours wins so that installing one from
/// the editor makes the editor use *that* one, and a project or a
/// distribution's copy is never shadowed by accident — it is simply second.
pub(super) fn resolve(command: &str) -> String {
    if let Some(path) = crate::state::paths::typed(command) {
        // One that is not there keeps its name, to be missed by.
        return whole(&path).unwrap_or(path).to_string_lossy().into_owned();
    }
    for dir in crate::user::server_bin_dirs() {
        if let Some(path) = executable_in(&dir, command, ENDINGS) {
            return path.to_string_lossy().into_owned();
        }
    }
    // The system finds a bare name on `PATH`, except on Windows, where it
    // tries `.exe` alone: npm and the like install a `.cmd`.
    if cfg!(windows)
        && let Some(path) = on_path(command)
    {
        return path.to_string_lossy().into_owned();
    }
    command.to_string()
}

/// A server Murci knows, as something to start.
fn known(server: &Known, config: &Lsp) -> ServerSpec {
    let told = told(server.command, config);
    ServerSpec {
        name: server.command.to_string(),
        command: told.clone().unwrap_or_else(|| server.command.to_string()),
        args: server.args.iter().map(|a| a.to_string()).collect(),
        env: expand_env(server.env),
        found: if told.is_some() { Found::Told } else { server.found },
        python: false,
        installer: server.install.first().map(|step| step.argv[0]),
        first_with: server.first_with,
    }
}

/// Where `lsp.json` says a server is, if it does.
fn told(name: &str, config: &Lsp) -> Option<String> {
    config.servers.get(name).map(|said| said.command.trim()).filter(|command| !command.is_empty()).map(str::to_string)
}

/// A server by its name in `lsp.json`: one Murci knows, this language's first,
/// or one that only the user does.
fn named(name: &str, language: Language, config: &Lsp) -> ServerSpec {
    let mut all = known_for(language).chain(Language::ALL.iter().flat_map(|language| known_for(*language)));
    if let Some(server) = all.find(|server| server.command == name) {
        return known(server, config);
    }
    ServerSpec {
        name: name.to_string(),
        command: told(name, config).unwrap_or_else(|| name.to_string()),
        args: Vec::new(),
        env: Vec::new(),
        found: Found::Told,
        python: false,
        installer: None,
        first_with: &[],
    }
}

/// One thing to try starting.
pub(super) struct Launch<'a> {
    pub(super) spec: &'a ServerSpec,
    /// Where it is, when it is not found by its name ([`resolve`]).
    pub(super) program: Option<PathBuf>,
}

/// What would be started for a project now, and the TypeScript or the Python
/// there where that is what its server is about. Another than a server was
/// started on makes it the wrong one.
#[derive(Clone, Debug, PartialEq)]
pub struct Basis {
    command: Option<String>,
    pub(super) program: Option<PathBuf>,
    typescript: Option<(PathBuf, String)>,
    pub(super) python: Option<PathBuf>,
}

/// Asks the disk, for a language whose server depends on it.
pub(super) fn basis(specs: &[ServerSpec], root: Option<&Path>, servers: Option<&Path>) -> Basis {
    let first = launches(specs, root, servers).into_iter().next();
    Basis {
        command: first.as_ref().map(|launch| launch.spec.command.clone()),
        program: first.and_then(|launch| launch.program),
        typescript: root.filter(|_| is_typescript(specs)).and_then(typescript::installed_for),
        python: root.filter(|_| specs.iter().any(|spec| spec.python)).and_then(python::environment_in),
    }
}

/// Whether what serves a language depends on the TypeScript of its project.
pub(super) fn is_typescript(specs: &[ServerSpec]) -> bool {
    specs.iter().any(|spec| candidates(Language::TypeScript).iter().any(|known| known.command == spec.name))
}

/// Whether what serves a language depends on what is installed in its project.
pub(super) fn is_of_its_project(specs: &[ServerSpec]) -> bool {
    is_typescript(specs) || specs.iter().any(|spec| spec.python)
}

/// What to try for a project, best first: TypeScript's own server where the
/// project has one, and one that says it goes first there. TypeScript's under
/// `servers` is there for want of the others.
pub(super) fn launches<'a>(specs: &'a [ServerSpec], root: Option<&Path>, servers: Option<&Path>) -> Vec<Launch<'a>> {
    let mut found: Vec<Launch> = Vec::with_capacity(specs.len());
    for spec in specs {
        match spec.found {
            Found::Named | Found::Told => {
                let first = root.is_some_and(|root| spec.first_with.iter().any(|name| root.join(name).is_file()));
                found.insert(if first { 0 } else { found.len() }, Launch { spec, program: None });
            }
            Found::Typescript => {
                let theirs = root.and_then(typescript::of_project);
                let at = if theirs.is_some() { 0 } else { found.len() };
                if let Some(program) = theirs.or_else(|| typescript::installed_in(servers?)) {
                    found.insert(at, Launch { spec, program: Some(program) });
                }
            }
        }
    }
    found
}

/// The servers that stand beside a language's main one: linters, and what reads
/// a framework out of the text. Each only in the projects set up for it.
pub struct Beside {
    pub known: Known,
    pub languages: &'static [Language],
    /// The files that say a project uses it.
    pub marks: &'static [Mark],
}

const SCRIPTS: &[Language] = &[Language::JavaScript, Language::TypeScript, Language::Tsx];

pub const BESIDE: &[Beside] = &[
    Beside {
        known: row!("biome", &["lsp-proxy"], npm!("{biome}"), "needs npm"),
        languages: &[Language::JavaScript, Language::TypeScript, Language::Tsx, Language::Json, Language::Css],
        marks: &[Mark::Named("biome.json"), Mark::Named("biome.jsonc")],
    },
    Beside {
        known: row!("oxlint", &["--lsp"], npm!("{oxlint}"), "needs npm"),
        languages: SCRIPTS,
        marks: &[Mark::Named(".oxlintrc.json"), Mark::Named("oxlint.config.ts")],
    },
    Beside {
        known: row!("ruff", &["server"], pip!("{ruff}"), "needs python3"),
        languages: &[Language::Python],
        marks: &[Mark::Named("ruff.toml"), Mark::Named(".ruff.toml"), Mark::Saying("pyproject.toml", |text| text.contains("[tool.ruff"))],
    },
];

/// Every server Murci knows for a language, the main ones first.
pub fn known_for(language: Language) -> impl Iterator<Item = &'static Known> {
    let beside = BESIDE.iter().filter(move |beside| beside.languages.contains(&language)).map(|beside| &beside.known);
    candidates(language).iter().chain(beside)
}

/// One server of a language, whichever of these it turns out to be.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    id: ServerId,
    /// Best first.
    specs: Vec<ServerSpec>,
    /// Only in the projects set up for it.
    beside: bool,
}

impl Place {
    /// Known by everything that may be tried for it, so that one chosen by name
    /// is not taken for the best of several that starts with it.
    fn of(specs: Vec<ServerSpec>, beside: bool) -> Place {
        let id = specs.iter().map(|spec| spec.name.as_str()).collect::<Vec<_>>().join(", ").into();
        Place { id, specs, beside }
    }
}

/// Which servers each language has, by what `lsp.json` says. Worked out when
/// that is read, and the same on both sides: the state asks it whose a file is,
/// the worker what to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Registry {
    /// In the order they are asked.
    served: HashMap<Language, Vec<Place>>,
}

impl Default for Registry {
    fn default() -> Registry {
        Registry::of(&Lsp::default())
    }
}

impl Registry {
    /// A language `use` says nothing of has the best server installed of those
    /// known for it, and the ones its project is set up for. One it does has
    /// those it names, all of them, and no other in their place.
    pub fn of(config: &Lsp) -> Registry {
        let places = |language: Language| match config.chosen_for(language) {
            Some(names) => {
                let mut seen = HashSet::new();
                names.iter().filter(|name| seen.insert(*name)).map(|name| Place::of(vec![named(name, language, config)], false)).collect()
            }
            None => {
                let main: Vec<ServerSpec> = candidates(language).iter().map(|server| known(server, config)).collect();
                let beside = BESIDE.iter().filter(|beside| beside.languages.contains(&language));
                let main = Some(main).filter(|main| !main.is_empty()).map(|main| Place::of(main, false));
                main.into_iter().chain(beside.map(|beside| Place::of(vec![known(&beside.known, config)], true))).collect::<Vec<_>>()
            }
        };
        // And a syntax we have no row for, where somebody named it.
        let others = config.chosen.keys().map(|name| Language::called(name)).filter(|language| matches!(language, Language::Other(_)));
        let mut served: HashMap<Language, Vec<Place>> =
            Language::ALL.iter().copied().chain(others).map(|language| (language, places(language))).filter(|(_, places)| !places.is_empty()).collect();
        // One server is one process, whichever language it was asked for by.
        let of_python: HashSet<ServerId> = served.get(&Language::Python).into_iter().flatten().map(|place| place.id.clone()).collect();
        for place in served.values_mut().flatten().filter(|place| of_python.contains(&place.id)) {
            place.specs.iter_mut().for_each(|spec| spec.python = true);
        }
        Registry { served }
    }

    /// Whether any server is meant for a language: what decides whether a
    /// question is worth asking at all.
    pub fn serves(&self, language: Language) -> bool {
        self.served.contains_key(&language)
    }

    /// The servers that have the files of a language in a project, in the order
    /// they are asked. `set_up` are those the project has the files of
    /// ([`set_up_for`](crate::workers::project::set_up_for)).
    ///
    /// Each is the thing there is one of per project, and it is not the language.
    /// `typescript-language-server` answers for JavaScript, TypeScript and TSX
    /// alike; keying a server by the language instead started three of them for
    /// one project — three node processes, three copies of the same index, and
    /// three disagreeing ideas of which files are open. A `.d.ts` named by the
    /// JavaScript one's answer went to the TypeScript one, which had never been
    /// told the file exists and said nothing at all.
    ///
    /// What may be tried rather than the one that turns out to be installed,
    /// so the answer is the same for two languages however the machine is set up:
    /// falling through to a second candidate is a property of this machine, and
    /// the languages that share a server share it there too.
    pub fn keys(&self, language: Language, root: &Root, set_up: &[&str]) -> Vec<Key> {
        let here = |place: &&Place| !place.beside || place.specs.iter().any(|spec| set_up.contains(&spec.name.as_str()));
        self.served.get(&language).into_iter().flatten().filter(here).map(|place| (place.id.clone(), root.clone())).collect()
    }

    /// The first of them, for what one server is enough for.
    pub fn key(&self, language: Language, root: Root) -> Option<Key> {
        let main = self.served.get(&language)?.iter().find(|place| !place.beside)?;
        Some((main.id.clone(), root))
    }

    /// What to try for a server, best first. Nothing for one that is not meant
    /// for any language any more.
    pub fn specs(&self, id: &ServerId) -> &[ServerSpec] {
        self.served.values().flatten().find(|place| place.id == *id).map_or(&[], |place| &place.specs)
    }

    /// The name of the first to be tried for a server, until one is running.
    pub fn best<'a>(&'a self, key: &'a Key) -> &'a str {
        self.specs(&key.0).first().map_or(&key.0, |spec| &spec.name)
    }

    /// Every language this server answers for.
    pub fn languages<'a>(&'a self, id: &'a ServerId) -> impl Iterator<Item = Language> + 'a {
        self.served.iter().filter(move |(_, places)| places.iter().any(|place| place.id == *id)).map(|(language, _)| *language)
    }

    /// The languages whose servers are not what they are in `other`.
    pub fn changed<'a>(&'a self, other: &'a Registry) -> impl Iterator<Item = Language> + 'a {
        let all: HashSet<Language> = self.served.keys().chain(other.served.keys()).copied().collect();
        all.into_iter().filter(|language| self.served.get(language) != other.served.get(language))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(config: &Lsp, language: Language, project: &Path, servers: &Path) -> Vec<(String, Option<PathBuf>)> {
        let registry = Registry::of(config);
        launches(registry.specs(&registry.key(language, None).expect("a server").0), Some(project), Some(servers)).into_iter().map(|launch| (launch.spec.name.clone(), launch.program)).collect()
    }

    /// Which TypeScript answers is the project's to say, or the user's: never
    /// the file's that happened to need it first.
    #[test]
    fn a_projects_own_server_goes_first_and_a_chosen_one_is_the_only_one() {
        let root = crate::testing::temp_root().join("murci-native-typescript");
        let program = typescript::pretend(&root.join("new"), "7.1.2").expect("write");
        typescript::pretend(&root.join("old"), "5.9.3").expect("write");
        std::fs::create_dir_all(root.join("deno")).expect("a folder");
        std::fs::write(root.join("deno/deno.json"), "{}").expect("write");
        let servers = root.join("servers");
        let ours = typescript::pretend(&servers.join(typescript::OURS), "7.1.2").expect("write");
        let tsc = |program: &PathBuf| ("tsc".to_string(), Some(program.clone()));
        let other = |name: &str| (name.to_string(), None);
        for language in [Language::JavaScript, Language::TypeScript, Language::Tsx] {
            let first = |project: &str| order(&Lsp::default(), language, &root.join(project), &servers)[0].clone();
            assert_eq!(first("new"), tsc(&program));
            assert_eq!(first("old"), other("typescript-language-server"));
            assert_eq!(first("deno"), other("deno"));
            let only = |name: &str, project: &str| {
                let config = Lsp { chosen: [(language.lsp_id().to_string(), vec![name.to_string()])].into(), ..Lsp::default() };
                order(&config, language, &root.join(project), &servers)
            };
            assert_eq!(only("typescript-language-server", "new"), [other("typescript-language-server")]);
            assert_eq!(only("tsc", "new"), [tsc(&program)]);
            assert_eq!(only("tsc", "old"), [tsc(&ours)]);
        }
    }

    #[test]
    fn what_lsp_json_says_of_a_language_is_what_serves_it() {
        let config: Lsp = crate::user::jsonc::from_str(
            r#"{ "use": { "python": ["ty"], "php": ["mine"], "lua": [], "go": ["rust-analyzer"] },
                 "servers": { "mine": { "command": "/opt/php-ls" }, "clangd": { "command": "/opt/clangd" } } }"#,
        )
        .expect("reads");
        let registry = Registry::of(&config);
        let named = |language| registry.keys(language, &None, &[]).into_iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>();
        assert_eq!(named(Language::Python), ["ty"]);
        assert_eq!(named(Language::Php), ["mine"]);
        assert_eq!(registry.specs(&"mine".into())[0].command, "/opt/php-ls");
        assert!(!registry.serves(Language::Lua) && registry.key(Language::Lua, None).is_none());
        // One known for another language is that one, and one process with it.
        assert_eq!(registry.key(Language::Go, None), registry.key(Language::Rust, None));
        // Said where it is, it is still in its place among the others.
        let c = registry.specs(&registry.key(Language::C, None).expect("a server").0);
        assert_eq!((c[0].name.as_str(), c[0].command.as_str(), c[0].found), ("clangd", "/opt/clangd", Found::Told));
        assert!(c.len() > 1);
        // Each named is a server of its own, and one that stands beside is only
        // where the project is set up for it, unless it is named.
        let several = Registry::of(&crate::user::jsonc::from_str(r#"{ "use": { "python": ["ty", "ruff", "ty"] } }"#).expect("reads"));
        let of = |registry: &Registry, set_up: &[&str]| registry.keys(Language::Python, &None, set_up).into_iter().map(|(id, _)| id.to_string()).collect::<Vec<_>>();
        assert_eq!(of(&several, &[]), ["ty", "ruff"]);
        assert_eq!(of(&Registry::default(), &[]).len(), 1);
        assert_eq!(of(&Registry::default(), &["ruff"])[1..], ["ruff"]);
        assert!(several.specs(&"ruff".into())[0].python);

        let mut changed: Vec<&str> = registry.changed(&Registry::default()).map(Language::lsp_id).collect();
        changed.sort_unstable();
        assert_eq!(changed, ["c", "cpp", "go", "lua", "php", "python"]);
    }
}
