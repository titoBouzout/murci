//! The servers that Murci knows: how each is started, and how it is got.
//!
//! Written from what each says of itself. One that says "not tried" here was
//! never run by us: what it needs was not at hand.

use crate::syntax::Language;
use crate::workers::project::Mark;
use std::path::{Path, PathBuf};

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
    /// In what a download of ours left, which another program runs: looked for
    /// by `file`, under the folder of servers.
    Run { by: &'static str, file: &'static str },
    /// In another program, while that runs: it is reached by its port.
    Listening,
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
    /// `{workspace}` is a folder for what it keeps about the project, `{root}`
    /// the editor's own folder of servers.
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

const LINUX: bool = cfg!(target_os = "linux");
const MAC: bool = cfg!(target_os = "macos");
const ARM: bool = cfg!(target_arch = "aarch64");

/// What `{platform}` is in the address of each download: what its project calls
/// its build for Linux on Intel and on ARM, for a Mac with each, and for
/// Windows. Empty where it has none. How it ends says how it is unpacked.
const PLATFORMS: &[(&str, [&str; 5])] = &[
    ("clangd", ["linux", "", "mac", "mac", "windows"]),
    ("lua_language_server", ["linux-x64.tar.gz", "linux-arm64.tar.gz", "darwin-x64.tar.gz", "darwin-arm64.tar.gz", "win32-x64.zip"]),
    ("marksman", ["marksman-linux-x64", "marksman-linux-arm64", "marksman-macos", "marksman-macos", "marksman.exe"]),
    ("emmylua", ["linux-x64.tar.gz", "linux-aarch64-glibc.2.17.tar.gz", "darwin-x64.tar.gz", "darwin-arm64.tar.gz", "win32-x64.zip"]),
    ("markdown_oxide", ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-apple-darwin", "aarch64-apple-darwin", "x86_64-pc-windows-gnu.exe"]),
    ("superhtml", ["x86_64-linux-musl.tar.xz", "aarch64-linux.tar.xz", "x86_64-macos.zip", "aarch64-macos.zip", "x86_64-windows.zip"]),
    ("lemminx", ["linux-x86_64.zip", "linux-aarch_64.zip", "osx-x86_64.zip", "osx-aarch_64.zip", "win32.zip"]),
    ("neocmakelsp", ["x86_64-unknown-linux-gnu.tar.gz", "aarch64-unknown-linux-gnu.tar.gz", "universal-apple-darwin.tar.gz", "universal-apple-darwin.tar.gz", "x86_64-pc-windows-msvc.zip"]),
    ("zls", ["x86_64-linux.tar.xz", "aarch64-linux.tar.xz", "x86_64-macos.tar.xz", "aarch64-macos.tar.xz", "x86_64-windows.zip"]),
    ("serve_d", ["linux-x86_64.tar.gz", "", "osx-x86_64.tar.gz", "osx-arm64.tar.gz", "windows-x86_64.zip"]),
    ("ols", ["x86_64-unknown-linux-gnu.zip", "arm64-unknown-linux-gnu.zip", "x86_64-darwin.zip", "arm64-darwin.zip", "x86_64-pc-windows-msvc.zip"]),
    ("nimlangserver", ["linux-amd64.tar.gz", "linux-arm64.tar.gz", "macos-amd64.zip", "macos-arm64.zip", "windows-amd64.zip"]),
    ("crystalline", ["x86_64-unknown-linux-musl.gz", "", "", "arm64-apple-darwin.gz", ""]),
    ("kotlin_language_server", ["server.zip", "server.zip", "server.zip", "server.zip", "server.zip"]),
    ("clojure_lsp", ["linux-amd64.zip", "linux-aarch64.zip", "macos-amd64.zip", "macos-aarch64.zip", "windows-amd64.zip"]),
    ("luau_lsp", ["linux-x86_64.zip", "linux-arm64.zip", "macos.zip", "macos.zip", "win64.zip"]),
    ("expert", ["linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64", "windows_amd64.exe"]),
    ("elp", ["linux-x86_64-unknown-linux-gnu-otp-28.5.tar.gz", "linux-aarch64-unknown-linux-gnu-otp-28.5.tar.gz", "macos-x86_64-apple-darwin-otp-28.5.tar.gz", "macos-aarch64-apple-darwin-otp-28.5.tar.gz", "windows-x86_64-pc-windows-msvc-otp-28.5.tar.gz"]),
    ("dhall_lsp_server", ["x86_64-linux.tar.bz2", "", "x86_64-darwin.tar.bz2", "aarch64-darwin.tar.bz2", "x86_64-windows.zip"]),
    ("millet", ["x86_64-unknown-linux-gnu.gz", "aarch64-unknown-linux-gnu.gz", "x86_64-apple-darwin.gz", "aarch64-apple-darwin.gz", ""]),
    ("powershell_editor_services", [".zip", ".zip", ".zip", ".zip", ".zip"]),
    ("helm_ls", ["linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64", "windows_amd64.exe"]),
    ("bicep_langserver", [".zip", ".zip", ".zip", ".zip", ".zip"]),
    ("kdl_lsp", ["x86_64-unknown-linux-gnu.tar.xz", "aarch64-unknown-linux-gnu.tar.xz", "x86_64-apple-darwin.tar.xz", "aarch64-apple-darwin.tar.xz", "x86_64-pc-windows-msvc.zip"]),
    ("dts_lsp", ["x86_64-unknown-linux-musl.tar.gz", "", "x86_64-apple-darwin.tar.gz", "aarch64-apple-darwin.tar.gz", "x86_64-pc-windows-msvc.tar.gz"]),
    ("docker_language_server", ["linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64", "windows-amd64"]),
    ("terraform_ls", ["linux_amd64.zip", "linux_arm64.zip", "darwin_amd64.zip", "darwin_arm64.zip", "windows_amd64.zip"]),
    ("tofu_ls", ["Linux_x86_64.tar.gz", "Linux_arm64.tar.gz", "Darwin_x86_64.tar.gz", "Darwin_arm64.tar.gz", "Windows_x86_64.tar.gz"]),
    ("puppet_languageserver", [".zip", ".zip", ".zip", ".zip", ".zip"]),
    ("jsonnet_language_server", ["linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64", "windows_amd64.exe"]),
    ("regal", ["Linux_x86_64", "Linux_arm64", "", "Darwin_arm64", "Windows_x86_64.exe"]),
    ("protols", ["x86_64-unknown-linux-gnu.tar.gz", "aarch64-unknown-linux-gnu.tar.gz", "x86_64-apple-darwin.tar.gz", "aarch64-apple-darwin.tar.gz", "x86_64-pc-windows-msvc.zip"]),
    ("smithy_language_server", ["linux-x86_64.zip", "linux-aarch64.zip", "darwin-x86_64.zip", "darwin-aarch64.zip", "windows-x86_64.zip"]),
    ("texlab", ["x86_64-linux.tar.gz", "aarch64-linux.tar.gz", "x86_64-macos.tar.gz", "aarch64-macos.tar.gz", "x86_64-windows.zip"]),
    ("tinymist", ["linux-x64", "linux-arm64", "darwin-x64", "darwin-arm64", "win32-x64.exe"]),
    ("glsl_analyzer", ["x86_64-linux-musl.zip", "aarch64-linux-musl.zip", "x86_64-macos.zip", "aarch64-macos.zip", "x86_64-windows.zip"]),
    ("shader_language_server", ["x86_64-unknown-linux-gnu.zip", "", "", "", "x86_64-pc-windows-msvc.zip"]),
    ("wgsl_analyzer", ["x86_64-unknown-linux-gnu.gz", "aarch64-unknown-linux-gnu.gz", "x86_64-apple-darwin.gz", "aarch64-apple-darwin.gz", "x86_64-pc-windows-msvc.zip"]),
    ("slint_lsp", ["linux.tar.gz", "aarch64-unknown-linux-gnu.tar.gz", "macos.tar.gz", "macos.tar.gz", "windows-x86_64.zip"]),
    ("verible", ["linux-static-x86_64.tar.gz", "linux-static-arm64.tar.gz", "macOS.tar.gz", "macOS.tar.gz", "win64.zip"]),
    ("slang_server", ["linux-x64.tar.gz", "linux-arm64.tar.gz", "macos.tar.gz", "macos.tar.gz", "windows-x64.zip"]),
    ("svls", ["x86_64-lnx.zip", "", "x86_64-mac.zip", "aarch64-mac.zip", "x86_64-win.zip"]),
    ("vhdl_ls", ["x86_64-unknown-linux-gnu.zip", "", "", "aarch64-apple-darwin.zip", "x86_64-pc-windows-msvc.zip"]),
    ("ada_language_server", ["linux-x64.tar.gz", "linux-arm64.tar.gz", "darwin-x64.tar.gz", "darwin-arm64.tar.gz", "win32-x64.tar.gz"]),
    ("asm_lsp", ["x86_64-unknown-linux-gnu.tar.gz", "", "x86_64-apple-darwin.tar.gz", "aarch64-apple-darwin.tar.gz", ""]),
    ("starpls", ["linux-amd64.tar.gz", "linux-aarch64.tar.gz", "darwin-amd64.tar.gz", "darwin-arm64.tar.gz", "windows-amd64.zip"]),
    ("bazel_lsp", ["linux-amd64", "linux-arm64", "osx-amd64", "osx-arm64", "windows-amd64.exe"]),
    ("typos_lsp", ["x86_64-unknown-linux-gnu.tar.gz", "aarch64-unknown-linux-gnu.tar.gz", "x86_64-apple-darwin.tar.gz", "aarch64-apple-darwin.tar.gz", "x86_64-pc-windows-msvc.zip"]),
    ("harper_ls", ["x86_64-unknown-linux-gnu.tar.gz", "aarch64-unknown-linux-gnu.tar.gz", "x86_64-apple-darwin.tar.gz", "aarch64-apple-darwin.tar.gz", "x86_64-pc-windows-msvc.zip"]),
    ("ltex_ls_plus", ["linux-x64.tar.gz", "linux-aarch64.tar.gz", "mac-x64.tar.gz", "mac-aarch64.tar.gz", "windows-x64.zip"]),
    ("golangci_lint_langserver", ["Linux_x86_64.tar.gz", "Linux_arm64.tar.gz", "Darwin_x86_64.tar.gz", "Darwin_arm64.tar.gz", "Windows_x86_64.zip"]),
];

/// What a download is called for this machine.
pub(super) const fn platform(name: &str) -> &'static str {
    let here = if LINUX && !ARM {
        0
    } else if LINUX {
        1
    } else if MAC && !ARM {
        2
    } else if MAC {
        3
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        4
    } else {
        return "";
    };
    let mut at = 0;
    while at < PLATFORMS.len() {
        if ends_with(PLATFORMS[at].0, name) && name.len() == PLATFORMS[at].0.len() {
            return PLATFORMS[at].1[here];
        }
        at += 1;
    }
    panic!("a download that is not in the table")
}

const fn ends_with(text: &str, end: &str) -> bool {
    let (text, end) = (text.as_bytes(), end.as_bytes());
    let mut left = end.len();
    while left > 0 {
        if text.len() < end.len() || text[text.len() - end.len() + left - 1] != end[left - 1] {
            return false;
        }
        left -= 1;
    }
    true
}

/// Where the servers that are downloaded have their executable, under the
/// folder of servers. Asks the disk.
pub fn release_bin_dirs(root: &Path) -> Vec<PathBuf> {
    let mut releases: Vec<Release> = every().filter_map(|known| known.release).collect();
    releases.sort_unstable_by_key(|release| release.folder);
    releases.dedup_by_key(|release| release.folder);
    // One that is not there is a server that is not installed.
    let inside = |dir: PathBuf| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path());
    let of = |release: Release| {
        let start = vec![root.join(release.folder)];
        release.bin.split('/').filter(|part| !part.is_empty()).fold(start, |dirs, part| match part {
            "*" => dirs.into_iter().flat_map(inside).collect(),
            _ => dirs.into_iter().map(|dir| dir.join(part)).collect(),
        })
    };
    releases.into_iter().flat_map(of).collect()
}

/// What a gem needs to find the others installed with it.
const GEMS: &[(&str, &str)] = &[("GEM_HOME", "{root}/gems"), ("GEM_PATH", "{root}/gems")];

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
        row!($command, $args, $install, &[], $hint)
    };
    ($command:expr, $args:expr, $install:expr, $env:expr, $hint:expr) => {
        Known { command: $command, args: $args, install: $install, env: $env, hint: $hint, found: Found::Named, release: None, first_with: &[] }
    };
}
// The npm packages all install the same way. So do the pip ones, each into a
// virtualenv of its own: two of them may want different versions of a third.
macro_rules! npm {
    ($($package:expr),+) => {
        &[step!(&["npm", "install", "--prefix", "{root}", "-g", $($package),+])]
    };
}
macro_rules! pip {
    ($command:expr, $package:expr) => {
        const {
            const PIP: &str = if cfg!(windows) { concat!("{root}/venvs/", $command, "/Scripts/pip") } else { concat!("{root}/venvs/", $command, "/bin/pip") };
            let steps: &[Step] = &[step!(&["python3", "-m", "venv", concat!("{root}/venvs/", $command)]), step!(&[PIP, "install", "--upgrade", $package])];
            steps
        }
    };
}
macro_rules! gem {
    ($package:expr) => {
        &[step!(&["gem", "install", "--install-dir", "{root}/gems", $package])]
    };
}
macro_rules! go {
    ($module:expr) => {
        &[step!(&["go", "install", $module], &[("GOBIN", "{root}/bin")])]
    };
}
macro_rules! fetch {
    ($url:expr, $to:expr) => {
        step!(&["curl", "-fsSL", "-o", $to, $url])
    };
}
// A release, downloaded and unpacked in its own folder (`Plan::folder`), by the
// name it has in `external.json`. The `tar` of Windows and of macOS reads a zip;
// Linux's does not. What unpacks under another name is given its own.
macro_rules! unpacked {
    ($command:expr, $entry:expr) => {
        const {
            const AT: &str = platform($entry);
            const URL: &str = concat!("{", $entry, "}");
            const PROGRAM: &str = if cfg!(windows) { concat!($command, ".exe") } else { $command };
            const GZIPPED: &str = concat!($command, ".gz");
            let steps: &[Step] = if AT.is_empty() {
                &[]
            } else if ends_with(AT, ".zip") && LINUX {
                &[fetch!(URL, "download"), step!(&["unzip", "-q", "download"])]
            } else if ends_with(AT, ".zip") || ends_with(AT, ".tar.gz") || ends_with(AT, ".tar.xz") || ends_with(AT, ".tar.bz2") {
                &[fetch!(URL, "download"), step!(&["tar", "-xf", "download"])]
            } else if ends_with(AT, ".gz") {
                &[fetch!(URL, GZIPPED), step!(&["gzip", "-d", GZIPPED]), step!(&["chmod", "+x", $command])]
            } else if cfg!(windows) {
                &[fetch!(URL, PROGRAM)]
            } else {
                &[fetch!(URL, $command), step!(&["chmod", "+x", $command])]
            };
            steps
        }
    };
}
// The same, where what is in it is called after the machine.
macro_rules! renamed {
    ($command:expr, $entry:expr, $called:expr) => {
        if platform($entry).is_empty() {
            &[]
        } else if LINUX {
            &[fetch!(concat!("{", $entry, "}"), "download"), step!(&["unzip", "-q", "download"]), step!(&["sh", "-c", concat!("mv ", $called, " ", $command)])]
        } else if MAC {
            &[fetch!(concat!("{", $entry, "}"), "download"), step!(&["tar", "-xf", "download"]), step!(&["sh", "-c", concat!("mv ", $called, " ", $command)])]
        } else {
            &[fetch!(concat!("{", $entry, "}"), "download"), step!(&["tar", "-xf", "download"]), step!(&["cmd", "/c", concat!("ren ", $called, ".exe ", $command, ".exe")])]
        }
    };
}
/// One that is downloaded into a folder of its own.
macro_rules! release {
    ($command:expr, $args:expr, $bin:expr, $hint:expr, $install:expr) => {
        Known { release: Some(Release { folder: concat!("releases/", $command), bin: $bin }), ..row!($command, $args, $install, $hint) }
    };
}
macro_rules! archive {
    ($command:expr, $args:expr, $entry:expr, $bin:expr, $hint:expr) => {
        release!($command, $args, $bin, $hint, unpacked!($command, $entry))
    };
}
macro_rules! run {
    ($command:expr, $by:expr, $args:expr, $file:expr, $install:expr, $hint:expr) => {
        Known { found: Found::Run { by: $by, file: $file }, ..release!($command, $args, "", $hint, $install) }
    };
}

/// Every server we know how to speak to for a language, best first.
///
/// A list rather than a single row because one language has several equally
/// normal servers and which one a machine has is not something the editor can
/// know: [`launch`](super::supervisor) tries them in order and keeps the first
/// that is actually installed. Adding one is data, and one row.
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
            row!("basedpyright-langserver", &["--stdio"], pip!("basedpyright-langserver", "{basedpyright}"), "needs python3"),
            row!("ty", &["server"], pip!("ty", "{ty}"), "very fast, by the authors of ruff; needs python3"),
            row!("pyrefly", &["lsp"], pip!("pyrefly", "{pyrefly}"), "very fast, by Meta; shows only the surest errors until a project configures it; needs python3"),
            row!("pylsp", &[], pip!("pylsp", "{pylsp}"), "needs python3"),
            row!("jedi-language-server", &[], pip!("jedi-language-server", "{jedi_language_server}"), "needs python3"),
            row!("zuban", &["server"], pip!("zuban", "{zuban}"), "very fast, checks as mypy does; needs python3"),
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
            row!("flow", &["lsp"], npm!("{flow}"), "for what is written in Flow; needs npm"), // Not tried.
        ],
        Language::Json => &[
            row!(
                "vscode-json-language-server",
                &["--stdio"],
                npm!("{vscode_servers}"),
                "needs npm"
            ),
        ],
        Language::Html => &[
            row!(
            "vscode-html-language-server",
            &["--stdio"],
            npm!("{vscode_servers}"),
            "needs npm"
        ),
            archive!("superhtml", &["lsp"], "superhtml", "", "shows what is wrong in the HTML itself"),
        ],
        Language::Css | Language::Scss | Language::Less => &[
            row!(
            "vscode-css-language-server",
            &["--stdio"],
            npm!("{vscode_servers}"),
            "needs npm"
        ),
            row!("some-sass-language-server", &["--stdio"], npm!("{some_sass}"), "knows what a SCSS file brings from others; needs npm"),
        ],
        Language::Toml => &[
            row!("tombi", &["lsp"], npm!("{tombi}"), "needs npm"),
            row!(
                "taplo",
                &["lsp", "stdio"],
                &[step!(&["cargo", "install", "--root", "{root}", "{taplo}", "--locked"])],
                "needs cargo, and builds from source"
            ),
        ],
        Language::C | Language::Cpp | Language::ObjectiveC | Language::ObjectiveCpp => const { &[
            release!(
                "clangd",
                &[],
                "*/bin",
                if platform("clangd").is_empty() { "your distribution's clang-tools-extra or clangd package" } else { "needs curl, and unzip or tar" },
                if platform("clangd").is_empty() {
                    &[]
                } else if LINUX {
                    &[fetch!("{clangd}", "download"), step!(&["unzip", "-q", "download"])]
                } else {
                    &[fetch!("{clangd}", "download"), step!(&["tar", "-xf", "download"])]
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
                "bin",
                "needs Java 21 or later, python3, curl and tar",
                // Java first, so that without one nothing is downloaded.
                &[step!(&["java", "-version"]), fetch!("{jdtls}", "download"), step!(&["tar", "-xf", "download"])]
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
            row!( // Not tried.
                "roslyn-language-server",
                &["--stdio", "--autoLoadProjects"],
                &[step!(&["dotnet", "tool", "update", "--prerelease", "--tool-path", "{root}/bin", "{roslyn}"])],
                "Microsoft's own; needs the dotnet SDK"
            ),
            row!("omnisharp", &["-lsp"], &[], "install OmniSharp"),
        ],
        Language::Ruby => &[
            row!(
                "ruby-lsp",
                &[],
                gem!("{ruby_lsp}"),
                GEMS,
                "needs gem"
            ),
            row!(
                "solargraph",
                &["stdio"],
                gem!("{solargraph}"),
                GEMS,
                "needs gem"
            ),
            row!("srb", &["typecheck", "--lsp"], &[], "needs sorbet"),
            row!("steep", &["langserver"], gem!("{steep}"), GEMS, "needs gem, and a Steepfile"), // Not tried.
        ],
        Language::Php => &[
            row!("intelephense", &["--stdio"], npm!("{intelephense}"), "needs npm"),
            row!(
                "phpactor",
                &["language-server"],
                &[],
                "install Phpactor from phpactor.readthedocs.io"
            ),
            row!("devsense-php-ls", &["--stdio"], npm!("{devsense_php}"), "part of it is paid for; needs npm"),
        ],
        Language::Lua => &[
            archive!("lua-language-server", &[], "lua_language_server", "bin", "or your distribution's lua-language-server package"),
            archive!("emmylua_ls", &[], "emmylua", "", "very fast"),
        ],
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
        Language::Markdown => &[
            archive!("marksman", &["server"], "marksman", "", "follows the links between notes"),
            archive!("markdown-oxide", &[], "markdown_oxide", "", "for notes kept as Obsidian keeps them"),
        ],
        Language::Vue => &[
            row!("vue-language-server", &["--stdio"], npm!("{vue}"), "needs npm"),
        ],
        Language::Svelte => &[
            row!("svelteserver", &["--stdio"], npm!("{svelte}"), "needs npm"),
        ],
        Language::Astro => &[
            row!("astro-ls", &["--stdio"], npm!("{astro}", "{typescript}"), "needs npm"),
        ],
        Language::Mdx => &[
            row!("mdx-language-server", &["--stdio"], npm!("{mdx}", "{typescript}"), "needs npm"),
        ],
        Language::Handlebars => &[
            row!("ember-language-server", &["--stdio"], npm!("{ember}"), "for the templates of an Ember project; needs npm"),
        ],
        Language::Liquid => &[
            row!("shopify", &["theme", "language-server"], npm!("{shopify}"), "for the themes of Shopify; needs npm"),
        ],
        Language::Twig => &[
            row!("twiggy-language-server", &["--stdio"], npm!("{twiggy}"), "needs npm"),
        ],
        Language::Erb => &[
            row!("herb-language-server", &["--stdio"], npm!("{herb}"), "needs npm"),
        ],
        Language::Xml | Language::Dtd => const { &[
            release!("lemminx", &[], "", "by the makers of the Java one", renamed!("lemminx", "lemminx", "lemminx-*")),
        ] },
        Language::Cmake => &[
            archive!("neocmakelsp", &["stdio"], "neocmakelsp", "", ""),
            row!("cmake-language-server", &[], pip!("cmake-language-server", "{cmake_language_server}"), "needs cmake, and a python3 before 3.14"), // Not tried.
        ],
        Language::Zig => &[
            archive!("zls", &[], "zls", "", "goes with the Zig of its own version, and that is the newest"),
        ],
        Language::D => &[
            archive!("serve-d", &[], "serve_d", "", "needs a D compiler"),
        ],
        Language::Odin => const { &[
            release!("ols", &[], "", "needs Odin", renamed!("ols", "ols", "ols-*")),
        ] },
        Language::Nim => &[
            archive!("nimlangserver", &[], "nimlangserver", "", "needs Nim"),
        ],
        Language::Crystal => &[
            archive!("crystalline", &[], "crystalline", "", "needs Crystal"), // Not tried.
        ],
        Language::Gleam => &[
            row!("gleam", &["lsp"], &[], "comes with Gleam"), // Not tried.
        ],
        Language::Vala => &[
            row!("vala-language-server", &[], &[], "your distribution's vala-language-server package"), // Not tried.
        ],
        Language::Roc => &[
            row!("roc", &["experimental-lsp"], &[], "comes with Roc"), // Not tried.
        ],
        Language::Pony => &[
            row!("pony-lsp", &[], &[], "comes with Pony"), // Not tried.
        ],
        Language::Haxe => &[
            row!("haxe-language-server", &[], &[], "build it from github.com/vshaxe/haxe-language-server, and give its command in lsp.json"), // Not tried.
        ],
        Language::Kotlin => &[
            row!("kotlin-lsp", &["--stdio"], &[], "by JetBrains, from github.com/Kotlin/kotlin-lsp"), // Not tried.
            archive!("kotlin-language-server", &[], "kotlin_language_server", "server/bin", "needs Java"), // Not tried.
        ],
        Language::Scala => &[
            row!("metals", &[], &[], "cs install metals"), // Not tried.
        ],
        Language::Groovy => &[
            row!("groovy-language-server", &[], &[], "build it from github.com/GroovyLanguageServer/groovy-language-server, and give its command in lsp.json"), // Not tried.
        ],
        Language::Apex => &[
            row!("apex-jorje-lsp", &[], &[], "apex-jorje-lsp.jar is in the Apex extension of Salesforce: give the command that runs it in lsp.json"), // Not tried.
        ],
        Language::Clojure | Language::ClojureScript => &[
            archive!("clojure-lsp", &[], "clojure_lsp", "", ""), // Not tried.
        ],
        Language::FSharp => &[
            row!("fsautocomplete", &[], &[step!(&["dotnet", "tool", "update", "--tool-path", "{root}/bin", "{fsautocomplete}"])], "needs the dotnet SDK"), // Not tried.
        ],
        Language::Luau => &[
            archive!("luau-lsp", &["lsp"], "luau_lsp", "", ""),
        ],
        Language::Teal => &[
            row!("teal-language-server", &[], &[], "luarocks install teal-language-server"), // Not tried.
        ],
        Language::Perl => &[
            row!("perlnavigator", &["--stdio"], npm!("{perlnavigator}"), "needs npm"),
            row!("pls", &[], &[], "cpanm PLS"), // Not tried.
        ],
        Language::R => &[
            row!("R", &["--no-echo", "-e", "languageserver::run()"], &[], "needs R, and its package languageserver"), // Not tried.
        ],
        Language::Julia => &[
            row!("julia", &["--startup-file=no", "--history-file=no", "--quiet", "-e", "using LanguageServer; runserver()"], &[], "needs Julia, and its package LanguageServer"), // Not tried.
            row!("jetls", &["serve"], &[], "from github.com/aviatesk/JETLS.jl"), // Not tried.
        ],
        Language::Matlab => &[
            row!("matlab-language-server", &["--stdio"], &[], "build it from github.com/mathworks/MATLAB-language-server; needs MATLAB"), // Not tried.
        ],
        Language::Swift => &[
            row!("sourcekit-lsp", &[], &[], "comes with Swift"), // Not tried.
        ],
        Language::Dart => &[
            row!("dart", &["language-server", "--protocol=lsp"], &[], "comes with Dart and Flutter"), // Not tried.
        ],
        Language::Elixir | Language::Eex => const { &[
            archive!("expert", &["--stdio"], "expert", "", "by the Elixir project; needs Elixir"),
            release!( // Not tried.
                "elixir-ls",
                &[],
                "",
                "needs Elixir",
                if cfg!(windows) {
                    &[fetch!("{elixir_ls}", "download"), step!(&["tar", "-xf", "download"]), step!(&["cmd", "/c", "ren language_server.bat elixir-ls.bat"])]
                } else if LINUX {
                    &[fetch!("{elixir_ls}", "download"), step!(&["unzip", "-q", "download"]), step!(&["mv", "language_server.sh", "elixir-ls"])]
                } else {
                    &[fetch!("{elixir_ls}", "download"), step!(&["tar", "-xf", "download"]), step!(&["mv", "language_server.sh", "elixir-ls"])]
                }
            ),
        ] },
        Language::Erlang => &[
            archive!("elp", &["server"], "elp", "", "by WhatsApp; goes with the OTP of its download's name"), // Not tried.
        ],
        Language::Elm => &[
            row!("elm-language-server", &[], npm!("{elm_language_server}"), "needs npm and Elm"),
        ],
        Language::Haskell | Language::Cabal => &[
            row!("haskell-language-server-wrapper", &["--lsp"], &[], "ghcup install hls"), // Not tried.
        ],
        Language::OCaml => &[
            row!("ocamllsp", &[], &[], "opam install ocaml-lsp-server"), // Not tried.
        ],
        Language::PureScript => &[
            row!("purescript-language-server", &["--stdio"], npm!("{purescript_language_server}"), "needs npm and PureScript"),
        ],
        Language::ReScript => &[
            row!("rescript-language-server", &["--stdio"], npm!("{rescript_language_server}"), "needs npm"),
        ],
        Language::Rocq => &[
            row!("vsrocqtop", &[], &[], "opam install vsrocq-language-server"), // Not tried.
            row!("coq-lsp", &[], &[], "rocq-lsp: opam install coq-lsp"), // Not tried.
        ],
        Language::Dhall => &[
            archive!("dhall-lsp-server", &[], "dhall_lsp_server", "bin", ""), // Not tried.
        ],
        Language::Sml => &[
            archive!("millet-ls", &[], "millet", "", ""),
        ],
        Language::Lean => &[
            row!("lake", &["serve"], &[], "comes with Lean"), // Not tried.
        ],
        Language::Idris => &[
            row!("idris2-lsp", &[], &[], "from github.com/idris-community/idris2-lsp"), // Not tried.
        ],
        Language::Racket => &[
            row!("racket", &["--lib", "racket-langserver"], &[], "raco pkg install racket-langserver"), // Not tried.
        ],
        Language::Lisp => &[
            row!("cl-lsp", &[], &[], "ros install lem-project/lem cxxxr/cl-lsp"), // Not tried.
        ],
        Language::Fish => &[
            row!("fish-lsp", &["start"], npm!("{fish_lsp}"), "needs npm"), // Not tried.
        ],
        Language::Nushell => &[
            row!("nu", &["--lsp"], &[], "comes with Nushell"), // Not tried.
        ],
        Language::Just => &[
            row!("just-lsp", &[], pip!("just-lsp", "{just_lsp}"), "needs python3"),
        ],
        Language::PowerShell => &[
            run!("powershell-editor-services", "pwsh", &["-NoLogo", "-NoProfile", "-File", "{root}/releases/powershell-editor-services/PowerShellEditorServices/Start-EditorServices.ps1", "-Stdio", "-LogLevel", "Error"], "releases/powershell-editor-services/PowerShellEditorServices/Start-EditorServices.ps1", unpacked!("powershell-editor-services", "powershell_editor_services"), "needs PowerShell 7"), // Not tried.
        ],
        Language::VimL => &[
            row!("vim-language-server", &["--stdio"], npm!("{vim_language_server}"), "needs npm"),
        ],
        Language::Awk => &[
            row!("awk-language-server", &[], npm!("{awk_language_server}"), "needs npm, and a C++ compiler"), // Not tried.
        ],
        Language::Helm => &[
            archive!("helm_ls", &["serve"], "helm_ls", "", ""),
        ],
        Language::Bicep | Language::Bicepparam => &[
            run!("bicep-langserver", "dotnet", &["{root}/releases/bicep-langserver/Bicep.LangServer.dll"], "releases/bicep-langserver/Bicep.LangServer.dll", unpacked!("bicep-langserver", "bicep_langserver"), "needs dotnet"), // Not tried.
        ],
        Language::Pkl => &[
            run!("pkl-lsp", "java", &["-jar", "{root}/releases/pkl-lsp/pkl-lsp.jar"], "releases/pkl-lsp/pkl-lsp.jar", &[fetch!("{pkl_lsp}", "pkl-lsp.jar")], "needs Java 22 or later"), // Not tried.
        ],
        Language::Kdl => const { &[
            archive!("kdl-lsp", &[], "kdl_lsp", if cfg!(windows) { "" } else { "*" }, ""),
        ] },
        Language::BitBake => &[
            row!("language-server-bitbake", &["--stdio"], npm!("{bitbake_language_server}"), "by the Yocto Project; needs npm"),
        ],
        Language::Devicetree => &[
            row!("devicetree-language-server", &["--stdio"], npm!("{devicetree_language_server}"), "needs npm"),
            archive!("dts-lsp", &[], "dts_lsp", "", ""),
        ],
        Language::Dockerfile => &[
            archive!("docker-language-server", &["start", "--stdio"], "docker_language_server", "", "Docker's own"),
            row!("docker-langserver", &["--stdio"], npm!("{dockerfile_language_server}"), "needs npm"),
        ],
        Language::Terraform => &[
            archive!("terraform-ls", &["serve"], "terraform_ls", "", "needs Terraform"),
            archive!("tofu-ls", &["serve"], "tofu_ls", "", "needs OpenTofu"),
        ],
        Language::Nix => &[
            row!("nixd", &[], &[], "nix profile install nixpkgs#nixd"), // Not tried.
            row!("nil", &[], &[], "nix profile install nixpkgs#nil"), // Not tried.
        ],
        Language::Puppet => &[
            run!("puppet-languageserver", "ruby", &["{root}/releases/puppet-languageserver/puppet-languageserver", "--stdio"], "releases/puppet-languageserver/puppet-languageserver", unpacked!("puppet-languageserver", "puppet_languageserver"), "needs Ruby, and its gem puppet"), // Not tried.
        ],
        Language::Nginx => &[
            row!("nginx-language-server", &[], pip!("nginx-language-server", "{nginx_language_server}"), "needs a python3 before 3.14"), // Not tried.
        ],
        Language::Jsonnet => &[
            archive!("jsonnet-language-server", &[], "jsonnet_language_server", "", ""),
        ],
        Language::Cue => &[
            row!("cue", &["lsp"], &[], "comes with CUE"), // Not tried.
        ],
        Language::Rego => &[
            archive!("regal", &["language-server"], "regal", "", ""),
        ],
        Language::Sql => &[
            row!("sqls", &[], go!("{sqls}"), "asks the database that its own configuration names; needs go"), // Not tried.
        ],
        Language::PostgreSql => &[
            row!("postgres-language-server", &["lsp-proxy"], npm!("{postgres_language_server}"), "needs npm"),
        ],
        Language::GraphQl => &[
            row!("graphql-lsp", &["server", "-m", "stream"], npm!("{graphql}"), "needs npm, and a graphql.config.* in the project"),
        ],
        Language::Protobuf => &[
            row!("buf", &["lsp", "serve"], npm!("{buf}"), "needs npm"),
            archive!("protols", &[], "protols", "", ""),
        ],
        Language::Prisma => &[
            row!("prisma-language-server", &["--stdio"], npm!("{prisma}"), "needs npm"),
        ],
        Language::Smithy => &[
            archive!("smithy-language-server", &[], "smithy_language_server", "bin", ""), // Not tried.
        ],
        Language::Latex | Language::Bibtex => &[
            archive!("texlab", &[], "texlab", "", ""),
            row!("digestif", &[], &[], "luarocks install digestif"), // Not tried.
        ],
        Language::Typst => &[
            archive!("tinymist", &["lsp"], "tinymist", "", ""),
        ],
        Language::Restructuredtext => &[
            row!("esbonio", &["server"], pip!("esbonio", "{esbonio}"), "needs python3"),
        ],
        Language::Gherkin => &[
            row!("cucumber-language-server", &["--stdio"], npm!("{cucumber}"), "needs npm"),
        ],
        Language::Glsl => &[
            archive!("glsl_analyzer", &[], "glsl_analyzer", "bin", ""),
        ],
        Language::Hlsl => const { &[
            release!(
                "shader-language-server",
                &["--stdio"],
                "",
                "",
                if platform("shader_language_server").is_empty() {
                    &[]
                } else if LINUX {
                    // Packed without leave to run.
                    &[
                        fetch!("{shader_language_server}", "download"),
                        step!(&["unzip", "-q", "download"]),
                        step!(&["chmod", "+x", "shader-language-server"]),
                    ]
                } else {
                    &[fetch!("{shader_language_server}", "download"), step!(&["tar", "-xf", "download"])]
                }
            ),
        ] },
        Language::Slang => &[
            row!("slangd", &[], &[], "comes with Slang"), // Not tried.
        ],
        Language::Wgsl => &[
            archive!("wgsl-analyzer", &[], "wgsl_analyzer", "", ""),
        ],
        Language::Slint => const { &[
            archive!("slint-lsp", &[], "slint_lsp", if cfg!(windows) { "" } else { "slint-lsp" }, ""),
        ] },
        Language::GdScript => &[
            Known { found: Found::Listening, ..row!("godot", &["--relay", "127.0.0.1:6005"], &[], "answers while Godot has the project open") },
        ],
        Language::Qml => &[
            row!("qmlls", &[], &[], "comes with Qt"), // Not tried.
        ],
        Language::Verilog | Language::SystemVerilog => const { &[
            archive!("verible-verilog-ls", &[], "verible", if cfg!(windows) { "*" } else { "*/bin" }, ""),
            archive!("slang-server", &[], "slang_server", "", ""),
            archive!("svls", &[], "svls", if cfg!(windows) { "target/*/release" } else { "" }, ""),
        ] },
        Language::Vhdl => &[
            archive!("vhdl_ls", &[], "vhdl_ls", "*/bin", ""),
        ],
        Language::Fortran | Language::FortranFixed => &[
            row!("fortls", &[], pip!("fortls", "{fortls}"), "needs python3"),
        ],
        Language::Ada => &[
            archive!("ada_language_server", &[], "ada_language_server", "integration/vscode/ada/*/*", ""), // Not tried.
        ],
        Language::Assembly | Language::ArmAssembly => &[
            archive!("asm-lsp", &[], "asm_lsp", "", ""),
        ],
        Language::Solidity => &[
            row!("nomicfoundation-solidity-language-server", &["--stdio"], npm!("{solidity}"), "needs npm"),
        ],
        Language::RobotFramework => &[
            row!("robotcode", &["language-server"], pip!("robotcode", "{robotcode}"), "needs python3"),
        ],
        Language::Graphviz => &[
            row!("dot-language-server", &["--stdio"], npm!("{dot_language_server}"), "needs npm"),
        ],
        Language::Starlark => &[
            archive!("starpls", &["server"], "starpls", "", ""),
            archive!("bazel-lsp", &[], "bazel_lsp", "", "needs bazel"),
        ],
        // Coloured, and no server of its own.
        Language::PlainText | Language::Sass | Language::Blade | Language::GithubActions | Language::Other(_) => &[],
    }
}

/// Whose servers the files of a language have too: that of Vue knows the
/// templates, and asks TypeScript's for everything else.
pub fn also_of(language: Language) -> Option<Language> {
    (language == Language::Vue).then_some(Language::TypeScript)
}

/// The servers that stand beside a language's main one: linters, and what reads
/// a framework out of the text. Each only in the projects set up for it.
pub struct Beside {
    pub known: Known,
    pub languages: &'static [Language],
    /// What a project that uses it has.
    pub marks: &'static [Mark],
}

const STYLES: &[Language] = &[Language::Css, Language::Scss, Language::Less, Language::Sass, Language::Vue, Language::Svelte, Language::Astro, Language::Html];
/// What the scripts of a page are written in, those of a framework included.
const PAGES: &[Language] = &[
    Language::JavaScript,
    Language::TypeScript,
    Language::Tsx,
    Language::Vue,
    Language::Svelte,
    Language::Astro,
];

/// Where npm puts what it installs for us.
macro_rules! modules {
    ($path:expr) => {
        if cfg!(windows) { concat!("{root}/node_modules", $path) } else { concat!("{root}/lib/node_modules", $path) }
    };
}

pub const BESIDE: &[Beside] = &[
    Beside {
        known: row!("vscode-eslint-language-server", &["--stdio"], npm!("{vscode_servers}"), "ESLint, of the project's own; needs npm"),
        languages: PAGES,
        marks: &[
            Mark::Named("eslint.config.js"),
            Mark::Named("eslint.config.mjs"),
            Mark::Named("eslint.config.cjs"),
            Mark::Named("eslint.config.ts"),
            Mark::Named("eslint.config.mts"),
            Mark::Named("eslint.config.cts"),
            Mark::Named(".eslintrc"),
            Mark::Named(".eslintrc.js"),
            Mark::Named(".eslintrc.cjs"),
            Mark::Named(".eslintrc.json"),
            Mark::Named(".eslintrc.yml"),
            Mark::Named(".eslintrc.yaml"),
            Mark::Saying("package.json", |text| text.contains("\"eslintConfig\"")),
        ],
    },
    Beside {
        known: row!("biome", &["lsp-proxy"], npm!("{biome}"), "needs npm"),
        languages: &[
            Language::JavaScript,
            Language::TypeScript,
            Language::Tsx,
            Language::Json,
            Language::Css,
            Language::GraphQl,
            Language::Vue,
            Language::Svelte,
            Language::Astro,
        ],
        marks: &[Mark::Named("biome.json"), Mark::Named("biome.jsonc")],
    },
    Beside {
        known: row!("oxlint", &["--lsp"], npm!("{oxlint}"), "needs npm"),
        languages: PAGES,
        marks: &[Mark::Named(".oxlintrc.json"), Mark::Named("oxlint.config.ts")],
    },
    Beside {
        known: row!("stylelint-language-server", &["--stdio"], npm!("{stylelint}"), "Stylelint, of the project's own; needs npm"),
        languages: STYLES,
        marks: &[
            Mark::Named("stylelint.config.js"),
            Mark::Named("stylelint.config.mjs"),
            Mark::Named("stylelint.config.cjs"),
            Mark::Named("stylelint.config.ts"),
            Mark::Named(".stylelintrc"),
            Mark::Named(".stylelintrc.js"),
            Mark::Named(".stylelintrc.mjs"),
            Mark::Named(".stylelintrc.cjs"),
            Mark::Named(".stylelintrc.json"),
            Mark::Named(".stylelintrc.yml"),
            Mark::Named(".stylelintrc.yaml"),
            Mark::Saying("package.json", |text| text.contains("\"stylelint\"")),
        ],
    },
    Beside {
        known: row!("tailwindcss-language-server", &["--stdio"], npm!("{tailwindcss}"), "needs npm"),
        languages: &[
            Language::JavaScript,
            Language::Tsx,
            Language::Html,
            Language::Css,
            Language::Scss,
            Language::Less,
            Language::Vue,
            Language::Svelte,
            Language::Astro,
            Language::Mdx,
            Language::Handlebars,
            Language::Liquid,
            Language::Blade,
            Language::Twig,
            Language::Erb,
            Language::Eex,
            Language::Php,
        ],
        marks: &[
            Mark::Named("tailwind.config.js"),
            Mark::Named("tailwind.config.mjs"),
            Mark::Named("tailwind.config.cjs"),
            Mark::Named("tailwind.config.ts"),
            Mark::Saying("package.json", |text| text.contains("\"tailwindcss\"")),
        ],
    },
    Beside {
        known: row!(
            "ngserver",
            &["--stdio", "--tsProbeLocations", modules!(""), "--ngProbeLocations", modules!("/@angular/language-server")],
            npm!("{angular}", "{typescript}"),
            "Angular's; needs npm"
        ),
        languages: &[Language::Html, Language::TypeScript],
        marks: &[Mark::Named("angular.json")],
    },
    Beside {
        known: row!("ruff", &["server"], pip!("ruff", "{ruff}"), "needs python3"),
        languages: &[Language::Python],
        marks: &[Mark::Named("ruff.toml"), Mark::Named(".ruff.toml"), Mark::Saying("pyproject.toml", |text| text.contains("[tool.ruff"))],
    },
    Beside {
        known: row!("rubocop", &["--lsp"], gem!("{rubocop}"), GEMS, "needs gem"), // Not tried.
        languages: &[Language::Ruby],
        marks: &[Mark::Named(".rubocop.yml")],
    },
    Beside {
        known: archive!("golangci-lint-langserver", &[], "golangci_lint_langserver", "", "needs golangci-lint"),
        languages: &[Language::Go],
        marks: &[Mark::Named(".golangci.yml"), Mark::Named(".golangci.yaml"), Mark::Named(".golangci.toml"), Mark::Named(".golangci.json")],
    },
    Beside {
        known: row!("ansible-language-server", &["--stdio"], npm!("{ansible}"), "needs npm, and Ansible"),
        languages: &[Language::Yaml],
        marks: &[Mark::Named("ansible.cfg"), Mark::Named(".ansible-lint"), Mark::Named("galaxy.yml")],
    },
    Beside {
        known: row!("rumdl", &["server"], pip!("rumdl", "{rumdl}"), "needs python3"),
        languages: &[Language::Markdown, Language::Mdx],
        marks: &[
            Mark::Named(".rumdl.toml"),
            Mark::Named("rumdl.toml"),
            Mark::Named(".markdownlint.json"),
            Mark::Named(".markdownlint.jsonc"),
            Mark::Named(".markdownlint.yaml"),
            Mark::Named(".markdownlint.yml"),
            Mark::Saying("pyproject.toml", |text| text.contains("[tool.rumdl")),
        ],
    },
    Beside {
        known: row!("ast-grep", &["lsp"], npm!("{ast_grep}"), "needs npm"),
        languages: &[
            Language::JavaScript,
            Language::TypeScript,
            Language::Tsx,
            Language::Html,
            Language::Css,
            Language::Python,
            Language::Rust,
            Language::Go,
            Language::C,
            Language::Cpp,
            Language::Java,
            Language::CSharp,
            Language::Kotlin,
            Language::Swift,
            Language::Ruby,
            Language::Php,
            Language::Lua,
            Language::Bash,
            Language::Scala,
            Language::Elixir,
            Language::Haskell,
        ],
        marks: &[Mark::Named("sgconfig.yml"), Mark::Named("sgconfig.yaml")],
    },
];

/// The servers of no language in particular: none of them runs until it is
/// named in `lsp.json`.
pub const ON_REQUEST: &[Known] = &[
    row!("emmet-language-server", &["--stdio"], npm!("{emmet}"), "abbreviations of HTML and CSS; needs npm"),
    archive!("typos-lsp", &[], "typos_lsp", if cfg!(windows) { "target/*/release" } else { "" }, "common typing mistakes in names and comments"),
    row!("cspell-lsp", &["--stdio"], npm!("{cspell}"), "spelling in code; needs npm"),
    archive!("harper-ls", &["--stdio"], "harper_ls", "", "English grammar"),
    archive!("ltex-ls-plus", &[], "ltex_ls_plus", "*/bin", "LanguageTool for LaTeX and Markdown; a big download"), // Not tried.
    row!("semgrep", &["lsp"], pip!("semgrep", "{semgrep}"), "security rules; needs python3"), // Not tried.
];

/// Every server Murci knows for a language, the main ones first.
pub fn known_for(language: Language) -> impl Iterator<Item = &'static Known> {
    let beside = BESIDE.iter().filter(move |beside| beside.languages.contains(&language)).map(|beside| &beside.known);
    candidates(language).iter().chain(beside)
}

/// The server of this name, whatever it is for.
pub fn by_name(name: &str) -> Option<&'static Known> {
    every().find(|known| known.command == name)
}

/// Every server there is, once for each language it is for.
pub fn every() -> impl Iterator<Item = &'static Known> {
    Language::ALL.iter().flat_map(|language| known_for(*language)).chain(ON_REQUEST)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A download named for no machine is no download, and of two rows with one
    /// name only the first would be read.
    #[test]
    fn a_download_is_called_what_its_machine_is() {
        for (name, calls) in PLATFORMS {
            assert!(calls.iter().any(|call| !call.is_empty()), "{name}");
            assert_eq!(PLATFORMS.iter().filter(|(other, _)| other == name).count(), 1, "{name}");
        }
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert!(PLATFORMS.iter().all(|(name, calls)| platform(name) == calls[0]));
        }
    }
}
