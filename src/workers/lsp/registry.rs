//! Which server answers for a language, and how it is started.

use super::*;
use std::collections::HashMap;
use std::path::Path;
use crossbeam_channel::Sender;
use crate::state::action::Action;
use crate::syntax::Language;
use crate::user::lsp::NativeTypescript;
use crate::workers::program::{executable_in, on_path, ENDINGS};


/// The plugin registry: one row per language server.
#[derive(Clone)]
pub struct ServerSpec {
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
}

impl ServerSpec {
    /// What it is called wherever it is spoken of.
    pub(super) fn name(&self) -> &str {
        name_of(&self.command)
    }
}

/// What a server is called, however it was named: `MURCI_LSP_*` may say where
/// it is, and it is still that server.
pub(super) fn name_of(command: &str) -> &str {
    let file = command.rsplit(['/', '\\']).next().unwrap_or(command);
    ENDINGS.iter().find_map(|ending| file.strip_suffix(ending)).filter(|name| !name.is_empty()).unwrap_or(file)
}

/// Where a server's executable is looked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    /// By its name: our own folders, then `PATH`.
    Named,
    /// By what `MURCI_LSP_<LANG>` says.
    Told,
    /// In a TypeScript package new enough to have it, the project's or ours: a
    /// `tsc` on `PATH` may be of any version, and most are no server.
    Typescript,
}

/// One command of an install, with the environment it needs.
///
/// `{root}` in either stands for the editor's own server directory, and is the
/// only reason any of this is a template: every install writes *there*, never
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
}

/// Where a server that is downloaded goes.
#[derive(Clone, Copy)]
pub struct Release {
    /// Its folder under the folder of servers. Not directly in that, which is
    /// on the `PATH` of a server: a folder found there by a server's name is
    /// an error, where nothing found is one to install.
    pub folder: &'static str,
    /// Where in that the executable is.
    pub bin: &'static str,
}

/// Python, and its `pip` in the virtualenv, by what each platform calls them.
const PYTHON: &str = if cfg!(windows) { "py" } else { "python3" };
const PIP: &str = if cfg!(windows) { "{root}/venv/Scripts/pip" } else { "{root}/venv/bin/pip" };

/// The servers of VS Code itself, which Microsoft does not publish apart from
/// it: its own compiled files, with a few fixes for other editors. One person's
/// package, so exactly the release that was read; read the next one before moving.
const VSCODE_SERVERS: &str = "@t1ckbase/vscode-langservers-extracted@2.0.6";

/// What the installs that download a release spell as `{name}`, `{root}` apart.
/// Those whose files are named by their version have it here.
const RELEASES: &[(&str, &str)] = &[
    ("{clangd}", "23.1.0"),
    ("{clangd-for}", CLANGD_FOR),
    ("{luals}", "3.19.4"),
    ("{luals-for}", LUALS_FOR),
    ("{marksman-for}", MARKSMAN_FOR),
    // The last that runs on Java 21; those after it want 25.
    ("{jdtls}", "1.61.0"),
    ("{jdtls-build}", "202609031315"),
];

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

const CLANGD_URL: &str = "https://github.com/clangd/clangd/releases/download/{clangd}/clangd-{clangd-for}-{clangd}.zip";
const MARKSMAN_URL: &str = "https://github.com/artempyanykh/marksman/releases/latest/download/{marksman-for}";

const CLANGD: Release = Release { folder: "releases/clangd", bin: "clangd_{clangd}/bin" };
const LUALS: Release = Release { folder: "releases/lua-language-server", bin: "bin" };
const MARKSMAN: Release = Release { folder: "releases/marksman", bin: "" };
const JDTLS: Release = Release { folder: "releases/jdtls", bin: "bin" };

/// Where the servers that are downloaded have their executable, under the
/// folder of servers.
pub fn release_bin_dirs() -> impl Iterator<Item = PathBuf> {
    [CLANGD, LUALS, MARKSMAN, JDTLS].into_iter().map(|release| Path::new(release.folder).join(fill_in(release.bin)))
}

fn fill_in(text: &str) -> String {
    RELEASES.iter().fold(text.to_string(), |text, (name, value)| text.replace(name, value))
}

/// Every server we know how to speak to for a language, best first.
///
/// A list rather than a single row because one language has several equally
/// normal servers and which one a machine has is not something the editor can
/// know: [`launch`] tries them in order and keeps the first that is actually
/// installed. Adding a language is still data, and still one row.
pub fn candidates(language: Language) -> &'static [Known] {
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
            Known { command: $command, args: $args, install: $install, env: &[], hint: $hint, found: Found::Named, release: None }
        };
        ($command:expr, $args:expr, $install:expr, $env:expr, $hint:expr) => {
            Known { command: $command, args: $args, install: $install, env: $env, hint: $hint, found: Found::Named, release: None }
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
                step!(&[PYTHON, "-m", "venv", "{root}/venv"]),
                step!(&[PIP, "install", "--upgrade", $package]),
            ]
        };
    }

    // A release, downloaded into `{new}` and unpacked there. The `tar` of
    // Windows and of macOS reads a zip; Linux's does not.
    macro_rules! fetch {
        ($url:expr, $to:expr) => {
            step!(&["curl", "-fsSL", "--create-dirs", "-o", $to, $url])
        };
    }
    macro_rules! release {
        ($command:expr, $args:expr, $release:expr, $install:expr, $hint:expr) => {
            Known { command: $command, args: $args, install: $install, env: &[], hint: $hint, found: Found::Named, release: Some($release) }
        };
    }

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
            row!("pyright-langserver", &["--stdio"], npm!("pyright"), "needs npm"),
            row!("basedpyright-langserver", &["--stdio"], pip!("basedpyright"), "needs python3"),
            row!("ty", &["server"], pip!("ty"), "very fast, by the authors of ruff; needs python3"),
            row!("pyrefly", &["lsp"], pip!("pyrefly"), "very fast, by Meta; shows only the surest errors until a project configures it; needs python3"),
            row!("pylsp", &[], pip!("python-lsp-server"), "needs python3"),
            row!("jedi-language-server", &[], pip!("jedi-language-server"), "needs python3"),
        ],
        // One server for the whole JavaScript family; the `languageId` we send
        // is what tells it which dialect a file is.
        Language::JavaScript | Language::TypeScript | Language::Tsx => &[
            row!(
                "typescript-language-server",
                &["--stdio"],
                // Pinned: from 7 on `typescript` has no `lib/tsserver.js`, and
                // without one every hover comes back `null`.
                npm!("typescript-language-server", "typescript@6"),
                "needs npm"
            ),
            // First instead where it is asked for: see [`launches`].
            Known {
                command: "tsc",
                args: &["--lsp", "--stdio"],
                install: &[step!(&["npm", "install", "--prefix", "{root}/typescript", "typescript@^7.1"])],
                env: &[],
                hint: "TypeScript's own server, from 7.1 on; needs npm",
                found: Found::Typescript,
                release: None,
            },
            row!("vtsls", &["--stdio"], npm!("@vtsls/language-server"), "needs npm"),
            row!("deno", &["lsp"], &[], "install Deno from deno.land"),
        ],
        Language::Json => &[
            row!(
                "vscode-json-language-server",
                &["--stdio"],
                npm!(VSCODE_SERVERS),
                "needs npm"
            ),
        ],
        Language::Html => &[row!(
            "vscode-html-language-server",
            &["--stdio"],
            npm!(VSCODE_SERVERS),
            "needs npm"
        )],
        Language::Css => &[row!(
            "vscode-css-language-server",
            &["--stdio"],
            npm!(VSCODE_SERVERS),
            "needs npm"
        )],
        Language::Toml => &[
            row!("tombi", &["lsp"], npm!("tombi"), "needs npm"),
            row!(
                "taplo",
                &["lsp", "stdio"],
                &[step!(&["cargo", "install", "--root", "{root}", "taplo-cli", "--locked"])],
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
                        fetch!(CLANGD_URL, "{new}/download"),
                        step!(&["unzip", "-q", "{new}/download", "-d", "{new}"]),
                    ]
                } else {
                    &[
                        fetch!(CLANGD_URL, "{new}/download"),
                        step!(&["tar", "-xf", "{new}/download", "-C", "{new}"]),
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
                &["go", "install", "golang.org/x/tools/gopls@latest"],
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
                        "https://download.eclipse.org/jdtls/milestones/{jdtls}/jdt-language-server-{jdtls}-{jdtls-build}.tar.gz",
                        "{new}/download"
                    ),
                    step!(&["tar", "-xf", "{new}/download", "-C", "{new}"]),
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
                &[step!(&["dotnet", "tool", "update", "--tool-path", "{root}/bin", "csharp-ls"])],
                "needs the dotnet SDK"
            ),
            row!("omnisharp", &["-lsp"], &[], "install OmniSharp"),
        ],
        Language::Ruby => &[
            row!(
                "ruby-lsp",
                &[],
                &[step!(&["gem", "install", "--install-dir", "{root}/gems", "ruby-lsp"])],
                &[("GEM_HOME", "{root}/gems"), ("GEM_PATH", "{root}/gems")],
                "needs gem"
            ),
            row!(
                "solargraph",
                &["stdio"],
                &[step!(&["gem", "install", "--install-dir", "{root}/gems", "solargraph"])],
                &[("GEM_HOME", "{root}/gems"), ("GEM_PATH", "{root}/gems")],
                "needs gem"
            ),
            row!("srb", &["typecheck", "--lsp"], &[], "needs sorbet"),
        ],
        Language::Php => &[
            row!("intelephense", &["--stdio"], npm!("intelephense"), "needs npm"),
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
                        "https://github.com/LuaLS/lua-language-server/releases/download/{luals}/lua-language-server-{luals}-{luals-for}",
                        "{new}/download"
                    ),
                    step!(&["tar", "-xf", "{new}/download", "-C", "{new}"]),
                ]
            },
            if LUALS_FOR.is_empty() { "your distribution's lua-language-server package" } else { "needs curl and tar" }
        )] },
        Language::Bash => &[row!(
            "bash-language-server",
            &["start"],
            npm!("bash-language-server"),
            "needs npm; finds problems where shellcheck is installed"
        )],
        Language::Yaml => &[row!(
            "yaml-language-server",
            &["--stdio"],
            npm!("yaml-language-server"),
            "needs npm"
        )],
        Language::Markdown => const { &[release!(
            "marksman",
            &["server"],
            MARKSMAN,
            if MARKSMAN_FOR.is_empty() {
                &[]
            } else if cfg!(windows) {
                &[fetch!(MARKSMAN_URL, "{new}/marksman.exe")]
            } else {
                &[fetch!(MARKSMAN_URL, "{new}/marksman"), step!(&["chmod", "+x", "{new}/marksman"])]
            },
            if MARKSMAN_FOR.is_empty() { "download marksman from its releases page" } else { "needs curl" }
        )] },
        Language::PlainText => &[],
    }
}

/// `{root}` -> the editor's own server directory, and the [`RELEASES`].
pub(super) fn expand(text: &str) -> String {
    let text = fill_in(text);
    match crate::user::servers_dir() {
        Some(root) => text.replace("{root}", &root.to_string_lossy()),
        None => text,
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
/// `MURCI_LSP_*` go by, and neither of those is about comments.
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
    if command.contains('/') || command.contains('\\') {
        return command.to_string();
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

/// What to try for a language, in order. Overridable per language with e.g.
/// `MURCI_LSP_RUST="/path/to/rust-analyzer --flag"`, which replaces the
/// list outright; an empty value disables the server for that language.
pub(super) fn specs_for(language: Language) -> Vec<ServerSpec> {
    if let Some(value) = override_of(language) {
        let mut parts = value.split_whitespace().map(str::to_string);
        let Some(command) = parts.next() else {
            return Vec::new();
        };
        return vec![ServerSpec {
            command,
            args: parts.collect(),
            env: Vec::new(),
            found: Found::Told,
            python: language == Language::Python,
            installer: None,
        }];
    }

    candidates(language)
        .iter()
        .map(|server| ServerSpec {
            command: server.command.to_string(),
            args: server.args.iter().map(|a| a.to_string()).collect(),
            env: expand_env(server.env),
            found: server.found,
            python: language == Language::Python,
            installer: server.install.first().map(|step| step.argv[0]),
        })
        .collect()
}

/// One thing to try starting.
pub(super) struct Launch<'a> {
    pub(super) spec: &'a ServerSpec,
    /// Where it is, when it is not found by its name ([`resolve`]).
    pub(super) program: Option<PathBuf>,
}

/// What would be started for a project now, and the TypeScript or the Python
/// there where that is what its server is about. Another than a server was started on makes it
/// the wrong one.
#[derive(Clone, Debug, PartialEq)]
pub struct Basis {
    command: Option<String>,
    pub(super) program: Option<PathBuf>,
    typescript: Option<(PathBuf, String)>,
    pub(super) python: Option<PathBuf>,
}

/// Asks the disk, for a language whose server depends on it.
pub(super) fn basis(specs: &[ServerSpec], root: Option<&Path>, servers: Option<&Path>, native: NativeTypescript) -> Basis {
    let first = launches(specs, root, servers, native).into_iter().next();
    Basis {
        command: first.as_ref().map(|launch| launch.spec.command.clone()),
        program: first.and_then(|launch| launch.program),
        typescript: root.filter(|_| is_typescript(specs)).and_then(typescript::installed_for),
        python: root.filter(|_| specs.iter().any(|spec| spec.python)).and_then(python::environment_in),
    }
}

/// Whether what serves a language depends on the TypeScript of its project.
pub(super) fn is_typescript(specs: &[ServerSpec]) -> bool {
    specs.iter().any(|spec| spec.found == Found::Typescript)
}

/// Whether what serves a language depends on what is installed in its project.
pub(super) fn is_of_its_project(specs: &[ServerSpec]) -> bool {
    is_typescript(specs) || specs.iter().any(|spec| spec.python)
}

/// What to try for a project, best first. TypeScript's own server goes before
/// everything where `native` asks for it: the project's, then the one under
/// `servers`. Not asked for, ours is still there for want of the others.
pub(super) fn launches<'a>(specs: &'a [ServerSpec], root: Option<&Path>, servers: Option<&Path>, native: NativeTypescript) -> Vec<Launch<'a>> {
    let mut found: Vec<Launch> = Vec::with_capacity(specs.len());
    for spec in specs {
        match spec.found {
            Found::Named | Found::Told => found.push(Launch { spec, program: None }),
            Found::Typescript => {
                let theirs = root.filter(|_| native != NativeTypescript::Never).and_then(typescript::of_project);
                let first = theirs.is_some() || native == NativeTypescript::Always;
                if let Some(program) = theirs.or_else(|| typescript::installed_in(servers?)) {
                    let at = if first { 0 } else { found.len() };
                    found.insert(at, Launch { spec, program: Some(program) });
                }
            }
        }
    }
    found
}

/// Whether any server is known for a language — what decides whether a
/// question is worth asking at all. Read on the UI thread, which has no
/// [`Registry`]; the same derivation answers both.
pub fn serves(language: Language) -> bool {
    match override_of(language) {
        Some(value) => !value.trim().is_empty(),
        None => !candidates(language).is_empty(),
    }
}

/// What `MURCI_LSP_<LANG>` says for a language, if it is set at all.
pub fn override_of(language: Language) -> Option<String> {
    std::env::var(format!("MURCI_LSP_{}", language.lsp_id().to_uppercase())).ok()
}

/// Which *server* a list of candidates names: the argv of the first of them.
///
/// This is the thing there is one of per project, and it is not the language.
/// `typescript-language-server` answers for JavaScript, TypeScript and TSX
/// alike; keying a server by the language instead started three of them for
/// one project — three node processes, three copies of the same index, and
/// three disagreeing ideas of which files are open. A `.d.ts` named by the
/// JavaScript one's answer went to the TypeScript one, which had never been
/// told the file exists and said nothing at all.
///
/// The *first* candidate rather than the one that turns out to be installed,
/// so the answer is the same for two languages however the machine is set up:
/// falling through to a second candidate is a property of this machine, and
/// the languages that share a server share it there too. A language pointed
/// somewhere else by hand (`MURCI_LSP_JAVASCRIPT`) resolves to a
/// different argv and therefore to a server of its own, which is the whole
/// point of saying so.
fn id_of(spec: &ServerSpec) -> ServerId {
    std::iter::once(spec.command.as_str())
        .chain(spec.args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The server a language is served by, as everything here is keyed by it. Read
/// on the UI thread, like [`serves`].
fn server_of(language: Language) -> Option<ServerId> {
    specs_for(language).first().map(id_of)
}

/// The one server that has the files of a language in a project.
pub fn key_of(language: Language, root: &Root) -> Option<Key> {
    Some((server_of(language)?, root.clone()))
}

/// Every language's servers, worked out once when the worker starts: the
/// registry and `MURCI_LSP_*` do not change while it runs, so no message has
/// to read the environment again to find out where it goes.
pub(super) struct Registry {
    served: HashMap<Language, (ServerId, Vec<ServerSpec>)>,
}

impl Registry {
    pub(super) fn from_env() -> Registry {
        let served = Language::ALL
            .iter()
            .filter_map(|&language| {
                let specs = specs_for(language);
                Some((language, (id_of(specs.first()?), specs)))
            })
            .collect();
        Registry { served }
    }

    /// The server a file of this language in this project talks to, or `None`
    /// when no server is known for the language at all.
    pub(super) fn key(&self, language: Language, root: Root) -> Option<Key> {
        Some((self.served.get(&language)?.0.clone(), root))
    }

    /// What to try for a language, best first.
    pub(super) fn specs(&self, language: Language) -> &[ServerSpec] {
        self.served.get(&language).map_or(&[], |(_, specs)| specs)
    }

    /// Every language this server answers for — who a status is about, and
    /// whose files have to be announced again when it dies.
    pub(super) fn languages<'a>(&'a self, id: &'a str) -> impl Iterator<Item = Language> + 'a {
        self.served
            .iter()
            .filter(move |(_, (served, _))| served == id)
            .map(|(language, _)| *language)
    }

    /// Say a server is gone, for the files of every language it answered for:
    /// `reopen` has them announced again.
    pub(super) fn lost(&self, actions: &Sender<Action>, key: &Key, reopen: bool) {
        for language in self.languages(&key.0) {
            let _ = actions.send(Action::LspServerLost { language, root: key.1.clone(), reopen });
        }
    }

    /// Say the same thing about every language this server answers for, in
    /// the project it serves: a status is about one server, and there is one
    /// of those per project.
    pub(super) fn announce(&self, actions: &Sender<Action>, key: &Key, status: LspStatus) {
        for language in self.languages(&key.0) {
            let _ = actions.send(Action::LspStatusChanged {
                language,
                root: key.1.clone(),
                status: status.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which TypeScript answers is the setting's, and the project's: never the
    /// file's that happened to need it first.
    #[test]
    fn a_native_typescript_is_used_where_it_is_asked_for() {
        use NativeTypescript::{Always, Never, Projects};
        let root = crate::testing::temp_root().join("murci-native-typescript");
        let program = typescript::pretend(&root.join("new"), "7.1.2").expect("write");
        typescript::pretend(&root.join("old"), "5.9.3").expect("write");
        let servers = root.join("servers");
        let ours = typescript::pretend(&servers.join(typescript::OURS), "7.1.2").expect("write");
        let tsc = |program: &PathBuf| ("tsc".to_string(), Some(program.clone()));
        let other = ("typescript-language-server".to_string(), None);
        for language in [Language::JavaScript, Language::TypeScript, Language::Tsx] {
            let specs = specs_for(language);
            let order = |project: &str, native| -> Vec<(String, Option<PathBuf>)> {
                let project = root.join(project);
                launches(&specs, Some(&project), Some(&servers), native).into_iter().take(2).map(|launch| (launch.spec.command.clone(), launch.program)).collect()
            };
            for project in ["new", "old"] {
                assert_eq!(order(project, Never), [other.clone(), tsc(&ours)]);
            }
            assert_eq!(order("new", Projects), [tsc(&program), other.clone()]);
            assert_eq!(order("old", Projects), [other.clone(), tsc(&ours)]);
            assert_eq!(order("new", Always), [tsc(&program), other.clone()]);
            assert_eq!(order("old", Always), [tsc(&ours), other.clone()]);
        }
        let rust = specs_for(Language::Rust);
        assert!(launches(&rust, Some(&root.join("new")), Some(&servers), Always).iter().all(|launch| launch.program.is_none()));
    }
}
