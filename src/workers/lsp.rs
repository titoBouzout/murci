//! Language-server client.
//!
//! One subprocess per language, supervised on its own thread. Adding a server
//! is data (`SERVERS`), not code. Everything the UI thread does here is a
//! channel push; everything that comes back is an `Action`. A server that is
//! missing, slow, or wedged degrades the diagnostics layer and nothing else.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use serde_json::{json, Value};

use crate::state::action::Action;
use crate::state::document::{Change, Diagnostic, Severity};
use crate::syntax::Language;

/// The plugin registry: one row per language server.
pub struct ServerSpec {
    pub command: String,
    pub args: Vec<String>,
    /// Environment the server needs to find what was installed with it — a
    /// gem's `GEM_HOME`, and nothing else so far.
    pub env: Vec<(String, String)>,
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
    pub args: &'static [&'static str],
    /// What to run to install it into the editor's own prefix, or empty when
    /// there is no such thing — a distro package, an SDK — in which case
    /// `hint` says what to do instead. Nothing here is ever run without being
    /// shown first.
    pub install: &'static [Step],
    /// Environment the installed server needs when it runs.
    pub env: &'static [(&'static str, &'static str)],
    /// What the install needs, or how to get the server by hand.
    pub hint: &'static str,
}

/// Every server we know how to speak to for a language, best first.
///
/// A list rather than a single row because one language has several equally
/// normal servers and which one a machine has is not something the editor can
/// know: `ensure` tries them in order and keeps the first that is actually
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
            Known { command: $command, args: $args, install: $install, env: &[], hint: $hint }
        };
        ($command:expr, $args:expr, $install:expr, $env:expr, $hint:expr) => {
            Known { command: $command, args: $args, install: $install, env: $env, hint: $hint }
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
                step!(&["{root}/venv/bin/pip", "install", "--upgrade", $package]),
            ]
        };
    }

    match language {
        // The one exception to installing into our own prefix: a toolchain
        // component belongs to the toolchain, and rustup is already per-user.
        Language::Rust => &[row!(
            "rust-analyzer",
            &[],
            &[step!(&["rustup", "component", "add", "rust-analyzer"])],
            "needs rustup; installs into the rustup toolchain, not here"
        )],
        Language::Python => &[
            row!("pyright-langserver", &["--stdio"], npm!("pyright"), "needs npm"),
            row!("basedpyright-langserver", &["--stdio"], pip!("basedpyright"), "needs python3"),
            row!("pylsp", &[], pip!("python-lsp-server"), "needs python3"),
            row!("jedi-language-server", &[], pip!("jedi-language-server"), "needs python3"),
        ],
        // One server for the whole JavaScript family; the `languageId` we send
        // is what tells it which dialect a file is.
        Language::JavaScript | Language::TypeScript | Language::Tsx => &[
            row!(
                "typescript-language-server",
                &["--stdio"],
                // `typescript@5`, pinned, and it has to stay pinned: npm's
                // `typescript` latest is now the 7.x native preview, which
                // ships a `tsgo` binary and *no* `lib/tsserver.js`. Installing
                // it leaves typescript-language-server with nothing to drive —
                // it starts, it answers `initialize`, it reports its bundled
                // TypeScript as "1.0.0", and every hover comes back `null`. A
                // server that is up and says nothing is the worst failure to
                // debug, so the version that has a tsserver in it is named.
                npm!("typescript-language-server", "typescript@5"),
                "needs npm"
            ),
            row!("vtsls", &["--stdio"], npm!("@vtsls/language-server"), "needs npm"),
            row!("deno", &["lsp"], &[], "install Deno from deno.land"),
        ],
        Language::Json => &[
            row!(
                "vscode-json-language-server",
                &["--stdio"],
                npm!("vscode-langservers-extracted"),
                "needs npm"
            ),
            row!("json-languageserver", &["--stdio"], &[], "needs npm"),
        ],
        Language::Html => &[row!(
            "vscode-html-language-server",
            &["--stdio"],
            npm!("vscode-langservers-extracted"),
            "needs npm"
        )],
        Language::Css => &[row!(
            "vscode-css-language-server",
            &["--stdio"],
            npm!("vscode-langservers-extracted"),
            "needs npm"
        )],
        Language::Toml => &[row!(
            "taplo",
            &["lsp", "stdio"],
            &[step!(&["cargo", "install", "--root", "{root}", "taplo-cli", "--locked"])],
            "needs cargo, and builds from source"
        )],
        Language::C | Language::Cpp => &[
            row!("clangd", &[], &[], "your distribution's clang-tools-extra package"),
            row!("ccls", &[], &[], "your distribution's ccls package"),
        ],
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
            row!("jdtls", &[], &[], "the Eclipse JDT language server"),
            row!("java-language-server", &[], &[], "needs a JDK"),
        ],
        Language::CSharp => &[
            row!(
                "csharp-ls",
                &[],
                &[step!(&["dotnet", "tool", "install", "--tool-path", "{root}/bin", "csharp-ls"])],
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
        Language::Lua => &[row!(
            "lua-language-server",
            &[],
            &[],
            "your distribution's lua-language-server package"
        )],
        Language::Bash => &[row!(
            "bash-language-server",
            &["start"],
            npm!("bash-language-server"),
            "needs npm"
        )],
        Language::Yaml => &[row!(
            "yaml-language-server",
            &["--stdio"],
            npm!("yaml-language-server"),
            "needs npm"
        )],
        Language::Markdown => &[row!(
            "marksman",
            &["server"],
            &[],
            "download marksman from its releases page"
        )],
        Language::PlainText => &[],
    }
}

/// `{root}` -> the editor's own server directory.
fn expand(text: &str) -> String {
    match crate::user::servers_dir() {
        Some(root) => text.replace("{root}", &root.to_string_lossy()),
        None => text.to_string(),
    }
}

fn expand_env(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), expand(value)))
        .collect()
}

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
    pub steps: Vec<PlanStep>,
    pub root: PathBuf,
}

/// The first candidate for a language that we can actually install, expanded.
/// `None` when every one of them needs a package manager we should not drive.
pub fn install_plan(language: Language) -> Option<Plan> {
    let known = candidates(language)
        .iter()
        .find(|known| !known.install.is_empty())?;
    Some(Plan {
        command: known.command.to_string(),
        steps: known
            .install
            .iter()
            .map(|step| PlanStep {
                argv: step.argv.iter().map(|a| expand(a)).collect(),
                env: expand_env(step.env),
            })
            .collect(),
        root: crate::user::servers_dir()?,
    })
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
/// `TEXTEDITOR_LSP_*` go by, and neither of those is about comments.
fn open_id(language: Language) -> &'static str {
    match language {
        Language::Json => "jsonc",
        other => other.lsp_id(),
    }
}

/// Where a server's executable actually is: what we installed for ourselves
/// first, then whatever `PATH` finds. Ours wins so that installing one from
/// the editor makes the editor use *that* one, and a project or a
/// distribution's copy is never shadowed by accident — it is simply second.
fn resolve(command: &str) -> String {
    if command.contains('/') || command.contains('\\') {
        return command.to_string();
    }
    for dir in crate::user::server_bin_dirs() {
        let path = dir.join(command);
        if path.is_file() {
            return path.to_string_lossy().into_owned();
        }
    }
    command.to_string()
}

/// What to try for a language, in order. Overridable per language with e.g.
/// `TEXTEDITOR_LSP_RUST="/path/to/rust-analyzer --flag"`, which replaces the
/// list outright; an empty value disables the server for that language.
pub fn specs_for(language: Language) -> Vec<ServerSpec> {
    let key = format!("TEXTEDITOR_LSP_{}", language.lsp_id().to_uppercase());
    if let Ok(value) = std::env::var(&key) {
        let value = value.trim();
        if value.is_empty() {
            return Vec::new();
        }
        let mut parts = value.split_whitespace().map(str::to_string);
        let Some(command) = parts.next() else {
            return Vec::new();
        };
        return vec![ServerSpec {
            command,
            args: parts.collect(),
            env: Vec::new(),
        }];
    }

    candidates(language)
        .iter()
        .map(|server| ServerSpec {
            command: server.command.to_string(),
            args: server.args.iter().map(|a| a.to_string()).collect(),
            env: expand_env(server.env),
        })
        .collect()
}

/// The first thing we would try — what a status label names before anything
/// has been spawned, and what tells a caller whether we know a server at all.
pub fn spec_for(language: Language) -> Option<ServerSpec> {
    specs_for(language).into_iter().next()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspStatus {
    NotConfigured,
    NotInstalled(String),
    Starting(String),
    Running(String),
    /// Busy with something it is telling us about (`$/progress`): indexing a
    /// project, loading a build graph. Says what, because the interesting part
    /// is that an answer is late for a reason and the reason is temporary.
    Working(String),
    Failed(String),
}

// No `label` here. Each of these reads differently where it is shown — one is
// a button, one is silence, the rest are a few words on the status line — and a
// single string for all five is how "rust-analyzer" ended up on the line as if
// the user had asked which server answered.

/// A position query: one request/response round trip about one character.
///
/// The vocabulary is deliberately small and closed — every one of these takes a
/// `TextDocumentPositionParams` and answers with either markup or locations, so
/// the client needs exactly two response shapes.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Ask {
    Hover,
    Definition,
    TypeDefinition,
    Implementation,
    Declaration,
    References,
    /// Everything this file *declares*, as the server names it. The one query
    /// here that is not about a position: it asks about the whole document, so
    /// there is nothing to point at and the position sent with it is ignored.
    Symbols,
    /// Where else in *this file* the thing at the caret appears
    /// (`textDocument/documentHighlight`). Not `References`, which is the same
    /// question asked of the whole project and answered with a list to walk:
    /// this one never leaves the file and is never read as a list. It is an
    /// underline under the other places the name you are standing in is used,
    /// and it is drawn instead of being reported.
    Occurrences,
    /// What could be typed here (`textDocument/completion`). A position query
    /// like the rest, and the only one whose answer is a *list to type from*
    /// rather than something to read — so it is the only one asked while the
    /// user is still typing, and the only one that may be asked again before
    /// the last answer has been looked at.
    Complete,
}

impl Ask {
    pub fn method(self) -> &'static str {
        match self {
            Ask::Hover => "textDocument/hover",
            Ask::Definition => "textDocument/definition",
            Ask::TypeDefinition => "textDocument/typeDefinition",
            Ask::Implementation => "textDocument/implementation",
            Ask::Declaration => "textDocument/declaration",
            Ask::References => "textDocument/references",
            Ask::Symbols => "textDocument/documentSymbol",
            Ask::Occurrences => "textDocument/documentHighlight",
            Ask::Complete => "textDocument/completion",
        }
    }

    /// What to call the result when there is none, and what to title a popup.
    pub fn label(self) -> &'static str {
        match self {
            Ask::Hover => "hover",
            Ask::Definition => "definition",
            Ask::TypeDefinition => "type definition",
            Ask::Implementation => "implementation",
            Ask::Declaration => "declaration",
            Ask::References => "references",
            Ask::Symbols => "symbols",
            Ask::Occurrences => "occurrences",
            Ask::Complete => "completions",
        }
    }
}

/// A place in a file, as a server reported it. LSP-native coordinates: the line
/// and the UTF-16 column, converted only when a document is at hand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loc {
    pub path: PathBuf,
    pub line: usize,
    pub character: usize,
}

/// A run of text in a file already known, in the same LSP-native coordinates
/// [`Loc`] uses: a document turns them into offsets, and the document is not
/// here. No path, because the question it answers never leaves the file it was
/// asked about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub character: usize,
    pub end_line: usize,
    pub end_character: usize,
}

/// One thing a file declares, as `textDocument/documentSymbol` reports it.
///
/// LSP-native coordinates, like [`Loc`], and for the same reason: the document
/// is what turns a line and a UTF-16 column into an offset, and the document is
/// not here. `range` is the whole declaration and `selection` is its *name* —
/// the run that is the symbol itself, which is what a jump lands on and what
/// gets marked once it has.
///
/// `depth` is how deeply nested it was in a server that answers with a tree; a
/// server that answers with a flat list gives everything a depth of zero. It is
/// carried rather than the children, because what this becomes is a list of
/// rows, and a row that has to be flattened at draw time is a row that pays for
/// its shape on every frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// The server's one-line gloss — a signature, a type. Empty when it offers
    /// none.
    pub detail: String,
    /// `SymbolKind` from the protocol: 1 is a file, 12 a function, 13 a
    /// variable. Kept as the number, because what it means to the screen is an
    /// icon and a colour and that mapping belongs where the icons are.
    pub kind: u32,
    pub line: usize,
    pub character: usize,
    pub end_line: usize,
    pub end_character: usize,
    pub depth: usize,
}

/// One thing that could be typed here, as `textDocument/completion` reports it.
///
/// LSP-native coordinates, like [`Loc`] and [`Symbol`], and for the same
/// reason: the document is what turns a line and a UTF-16 column into an
/// offset, and the document is not here.
///
/// Everything a *list* needs and nothing more. There is no documentation field
/// and nothing is resolved (`completionItem/resolve`): a paragraph about the
/// thing under the caret is what the hover is for, and asking for one per row
/// is a round trip per arrow key. `detail` is the one line servers already
/// send with the row — a signature, a type — and it is drawn beside the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// What the row says, and what most servers also mean to insert.
    pub label: String,
    /// The server's one-line gloss, empty when it offers none.
    pub detail: String,
    /// `CompletionItemKind` from the protocol: 3 is a function, 6 a variable.
    /// Kept as the number for the reason [`Symbol::kind`] is — what it means
    /// to the screen is an icon and a colour, and that belongs where the icons
    /// are.
    pub kind: u32,
    /// The text that actually goes in, which is not always the label:
    /// `println!` is offered as `println` in some servers' labels and inserted
    /// with its bang, and a method may be offered as `map(…)` and inserted as
    /// `map`.
    pub insert: String,
    /// What the typed prefix is matched against. The label for nearly
    /// everything; servers that offer `#[derive]` as `derive` set it so that
    /// typing `#` still finds the row.
    pub filter: String,
    /// The server's own idea of the order, which beats ours where two rows
    /// score the same: `sortText` is how rust-analyzer floats the field you
    /// actually meant above thirty trait methods.
    pub sort: String,
    /// `insertTextFormat == 2`: the text carries tab stops (`${1:name}`) that
    /// [`crate::state::completion`] flattens.
    pub snippet: bool,
    /// The thing exists and should not be used any more, by either of the two
    /// spellings the protocol has for it. Drawn struck through.
    pub deprecated: bool,
    /// Where the server says the replaced run *starts* (`textEdit.range`),
    /// when it named one. The end is always the caret: a completion replaces
    /// what has been typed towards it, never what is after it — the protocol
    /// allows an `insertReplaceEdit` that eats the rest of the word, and this
    /// client asks for the insert half of it.
    pub start: Option<(usize, usize)>,
    /// Edits elsewhere in the file that go in with it: the `use` line an
    /// auto-import completion needs. Applied only when nothing has been typed
    /// over them — see `AppState::accept_completion`.
    pub extra: Vec<(Span, String)>,
    /// The server's pick: what the list opens on rather than the first row.
    pub preselect: bool,
}

/// What came back. Versioned by the request id, not by content: the state that
/// asked knows which document and which buffer version the answer belongs to,
/// and drops it when that has moved on.
#[derive(Clone, Debug)]
pub enum LspReply {
    /// Markdown, as the server wrote it.
    Hover(String),
    Locations(Vec<Loc>),
    /// Runs of text in the file that was asked about, and only that file:
    /// what `textDocument/documentHighlight` answers.
    Ranges(Vec<Span>),
    /// What a file declares, in the order the server listed it — which is the
    /// order they appear in the file for every server worth using.
    Symbols(Vec<Symbol>),
    /// What could be typed here, in the order the server listed it, and
    /// whether it said the list is partial (`isIncomplete`) — which is the
    /// server saying "ask me again when they type more", and the only thing
    /// that makes a keystroke cost a round trip once a list is up.
    Completions { items: Vec<Completion>, incomplete: bool },
    /// The server answered, and the answer was nothing.
    Empty,
    Failed(String),
}

/// The project a file belongs to — the workspace root that holds it, or `None`
/// for a file that is under no root at all.
pub type Root = Option<PathBuf>;

/// Which server a file talks to. Not the language alone: two windows on two
/// projects want two servers for one language, each rooted where its own
/// project is, or the second project's imports resolve against the first
/// one's. The key travels with every message, and a document's is decided once
/// — when it is announced — so the file that was opened keeps talking to the
/// server it was opened on.
type Key = (Language, Root);

pub enum LspMessage {
    /// Every root still worth a server, declared rather than diffed: the
    /// worker kills the servers whose root is not in the list. Sent whenever a
    /// window's workspace changes, a window closes, or a document moves — the
    /// same shape as the filesystem worker's watches, and for the same reason.
    Roots(Vec<Root>),
    /// Ask about one position. `request` is ours, not the protocol's — it comes
    /// back untouched so the reply can be matched to what asked for it.
    Query {
        request: u64,
        kind: Ask,
        path: PathBuf,
        language: Language,
        root: Root,
        line: usize,
        character: usize,
    },
    DidOpen {
        path: PathBuf,
        language: Language,
        root: Root,
        version: u64,
        text: Rope,
    },
    DidChange {
        path: PathBuf,
        language: Language,
        root: Root,
        version: u64,
        text: Rope,
        /// The splices that got the text here, in the coordinates the server
        /// had — or `None` when they do not account for every version, which
        /// is what a reload looks like from here. The rope comes either way:
        /// whether the server can be told the difference is *its* answer
        /// (`textDocumentSync`), and it is not known until it has replied to
        /// `initialize`, which is after the editor stopped being able to work
        /// the splices out.
        changes: Option<Vec<Change>>,
    },
    /// Paths the filesystem worker saw change, for the servers to hear about.
    Watched(Vec<PathBuf>),
    /// Stop working on a question whose answer nobody will read: the pointer
    /// has moved on, or the document has. Dropping the reply is not enough —
    /// the server is still doing the work, and for the servers that hurt, the
    /// work is the memory.
    Cancel(u64),
    /// What the user said about the asking, for the parts of it that are the
    /// worker's: how long to wait for an answer, and how much memory a server
    /// that takes an opinion about it may have.
    Settings {
        answer_timeout_ms: u64,
        memory_mb: usize,
    },
    DidSave {
        path: PathBuf,
        language: Language,
        root: Root,
    },
    DidClose {
        path: PathBuf,
        language: Language,
        root: Root,
    },
    Shutdown,
    Internal(Internal),
}

pub enum Internal {
    /// The server answered `initialize`, with what it says it can do. Kept:
    /// what it will accept as a change, and which questions it answers at all,
    /// are things it has told us rather than things to find out by being
    /// refused.
    Initialized(Key, Value),
    /// The server said it is working on something (`$/progress`), and what.
    /// `None` when it says it has finished.
    ///
    /// Which is the difference between a server that is thinking and one that
    /// is wedged — the only difference there is from out here, and without it
    /// a cold rust-analyzer telling us it is indexing looks exactly like one
    /// that has stopped answering, and gets killed for saying so.
    Working(Key, Option<String>),
    Exited(Key, String),
}

#[derive(Clone)]
pub struct LspHandle {
    tx: Sender<LspMessage>,
}

impl LspHandle {
    /// The roots still in use — every window's workspace, and the root of
    /// every document that is open. Servers rooted anywhere else are shut down.
    pub fn roots(&self, roots: Vec<Root>) {
        let _ = self.tx.send(LspMessage::Roots(roots));
    }
    pub fn did_open(&self, path: PathBuf, language: Language, root: Root, version: u64, text: Rope) {
        let _ = self.tx.send(LspMessage::DidOpen {
            path,
            language,
            root,
            version,
            text,
        });
    }
    pub fn did_change(
        &self,
        path: PathBuf,
        language: Language,
        root: Root,
        version: u64,
        text: Rope,
        changes: Option<Vec<Change>>,
    ) {
        let _ = self.tx.send(LspMessage::DidChange {
            path,
            language,
            root,
            version,
            text,
            changes,
        });
    }
    /// What changed on disk under the folders the editor is watching.
    pub fn watched(&self, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            let _ = self.tx.send(LspMessage::Watched(paths));
        }
    }
    /// Nobody is waiting for this answer any more.
    pub fn cancel(&self, request: u64) {
        let _ = self.tx.send(LspMessage::Cancel(request));
    }
    pub fn settings(&self, answer_timeout_ms: u64, memory_mb: usize) {
        let _ = self.tx.send(LspMessage::Settings {
            answer_timeout_ms,
            memory_mb,
        });
    }
    pub fn did_save(&self, path: PathBuf, language: Language, root: Root) {
        let _ = self.tx.send(LspMessage::DidSave { path, language, root });
    }
    pub fn did_close(&self, path: PathBuf, language: Language, root: Root) {
        let _ = self.tx.send(LspMessage::DidClose { path, language, root });
    }
    pub fn query(
        &self,
        request: u64,
        kind: Ask,
        path: PathBuf,
        language: Language,
        root: Root,
        line: usize,
        character: usize,
    ) {
        let _ = self.tx.send(LspMessage::Query {
            request,
            kind,
            path,
            language,
            root,
            line,
            character,
        });
    }
    pub fn shutdown(&self) {
        let _ = self.tx.send(LspMessage::Shutdown);
    }
}

pub fn spawn(actions: Sender<Action>) -> LspHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    let self_tx = tx.clone();
    std::thread::Builder::new()
        .name("lsp-supervisor".into())
        .spawn(move || run(rx, self_tx, actions))
        .expect("spawn lsp supervisor");
    LspHandle { tx }
}

/// Requests we are waiting on, shared with the reader thread — the one thing
/// the two sides both touch. Written by the supervisor when a query goes out,
/// read and removed by the reader when the answer comes back; a lock held for
/// one map operation, on neither the UI thread nor any hot path.
type Pending = Arc<Mutex<HashMap<i64, (u64, Ask)>>>;

struct Server {
    child: Child,
    writer: Sender<Value>,
    /// The command that actually started, which is not always the first one we
    /// would have tried.
    command: String,
    initialized: bool,
    /// Notifications held back until `initialized` has been sent.
    queued: Vec<Value>,
    /// Edits held back the same way — as edits, not as the message they would
    /// become. What a `didChange` may say depends on what the server asked
    /// for, and it has not said yet: rendering one now would freeze it into
    /// the whole-file form for a server about to ask for the splices.
    held: HashMap<PathBuf, Batch>,
    /// Questions held back the same way, with what each of them is, so the one
    /// thing that can only be decided once the server has answered
    /// `initialize` — whether it answers this kind of question at all — is
    /// decided when they go rather than assumed when they were asked.
    queued_queries: Vec<(i64, Ask, Value)>,
    open: HashMap<PathBuf, u64>,
    pending: Pending,
    /// What the server said it can do, from its `initialize` reply. Empty
    /// until then, which is why nothing that reads it happens before.
    caps: Value,
    /// Whether it takes a `didChange` as the splices or only as the whole
    /// file, which is the `textDocumentSync` it declared.
    incremental: bool,
    /// Questions sent and not yet answered, with when they stop being worth
    /// waiting for. Pushed in order, so it is sorted by deadline and the next
    /// one to expire is the front.
    waiting: std::collections::VecDeque<(Instant, i64)>,
    /// Questions in a row that were never answered. A server that has stopped
    /// answering is not a server that has crashed — nothing dies, nothing is
    /// reported, and the editor waits forever — so this is what turns one into
    /// the other.
    silent: u32,
    /// Protocol request ids. `1` is `initialize`, so queries start past it.
    next_id: i64,
}

/// Coalesce `didChange` so a fast typist does not generate 60 full-document
/// syncs a second. The newest text per path wins.
const FLUSH_INTERVAL: Duration = Duration::from_millis(150);

/// How long a crash is remembered when counting how badly a server is doing.
/// One crash an hour is a server that hit something odd and should come back;
/// three inside a minute is a server that cannot survive what we hand it.
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const MAX_CRASHES: u32 = 3;

/// Questions in a row a server may leave unanswered before it is treated as
/// wedged and killed — which is a crash as far as everything else here is
/// concerned, so the files come back on its replacement.
const MAX_SILENT: u32 = 3;

/// The edits in hand for one file, waiting for the flush.
///
/// Both forms of the same thing: the splices, and the text they produce. Which
/// one is sent is the server's answer to `textDocumentSync`, and a batch may
/// be built before any server has answered anything — so it carries both and
/// the flush picks. `changes` is `None` once anything in the batch could not
/// be described as splices: from there the batch is the text, whatever else
/// arrives.
struct Batch {
    key: Key,
    version: u64,
    text: Rope,
    changes: Option<Vec<Change>>,
}

/// What the worker's half of `lsp.json` comes to. Not the whole of it: the
/// hover delay is the widget's and the popup width is the formatter's.
#[derive(Copy, Clone)]
struct Tuning {
    /// How long a question may go unanswered. `None` when the user turned the
    /// waiting off, and then nothing is ever given up on.
    timeout: Option<Duration>,
    /// Megabytes tsserver is allowed. `None` leaves it to decide.
    memory_mb: Option<usize>,
}

impl Default for Tuning {
    fn default() -> Tuning {
        Tuning {
            timeout: Some(Duration::from_secs(30)),
            memory_mb: Some(8192),
        }
    }
}

fn run(rx: Receiver<LspMessage>, self_tx: Sender<LspMessage>, actions: Sender<Action>) {
    let mut servers: HashMap<Key, Server> = HashMap::new();
    let mut pending: HashMap<PathBuf, Batch> = HashMap::new();
    let mut tuning = Tuning::default();
    // When each server last died, and how many times in a row it has been
    // dying. One entry per language/root that has ever crashed, which is
    // bounded by the servers there are, not by the crashes.
    let mut crashes: HashMap<Key, (Instant, u32)> = HashMap::new();
    // When the edits in hand are due at the server. Set by the first change of
    // a batch and cleared when the batch goes, rather than a ticker that runs
    // for the life of the process: with nothing to send there is nothing to
    // wake up for, and an editor sitting idle should let its threads sit too.
    // A deadline rather than a timer restarted per message, or a fast typist
    // would push the flush ahead of themselves and the server would hear
    // nothing until they stopped.
    let mut due: Option<Instant> = None;

    loop {
        let flush = match due {
            Some(at) => crossbeam_channel::at(at),
            None => crossbeam_channel::never(),
        };
        // The next question to run out of patience, across every server. One
        // timer for all of them rather than one per request: they are pushed
        // in the order they were sent and every one of them waits the same
        // time, so the front of each queue is the only candidate, and with
        // nothing in flight there is nothing to wake up for.
        let overdue = match servers.values().filter_map(|s| s.waiting.front()).map(|(at, _)| *at).min() {
            Some(at) => crossbeam_channel::at(at),
            None => crossbeam_channel::never(),
        };
        crossbeam_channel::select! {
            recv(rx) -> msg => {
                let Ok(msg) = msg else { break };
                match msg {
                    LspMessage::Shutdown => break,

                    LspMessage::Roots(roots) => {
                        // A server whose project nobody is looking at any more
                        // is a subprocess holding an index of a folder nothing
                        // refers to. Declared rather than diffed, so no call
                        // site can leak one by forgetting to pair a close with
                        // an open.
                        let dead: Vec<Key> = servers
                            .keys()
                            .filter(|(_, root)| !roots.contains(root))
                            .cloned()
                            .collect();
                        for key in dead {
                            let mut had_files = false;
                            if let Some(mut server) = servers.remove(&key) {
                                had_files = !server.open.is_empty();
                                let _ = server.child.kill();
                            }
                            pending.retain(|_, batch| batch.key != key);
                            // A root nobody is in should have no files in it
                            // either, so this is a disagreement rather than a
                            // tidy-up: something is still open on a server
                            // being killed. Reported like a crash — the files
                            // are announced again, to the server whose project
                            // they are in now — because a document left
                            // pointing at a killed server is the same silence,
                            // whichever of us was wrong about the root.
                            if had_files {
                                let _ = actions.send(Action::LspServerLost {
                                    language: key.0,
                                    root: key.1,
                                    reopen: true,
                                });
                            }
                        }
                    }

                    LspMessage::DidOpen { path, language, root, version, text } => {
                        // Whatever was in hand for this file described the
                        // conversation before this one: the server is about to
                        // be given the text itself.
                        pending.remove(&path);
                        let Some(server) = ensure(&mut servers, (language, root), &self_tx, &actions, &tuning) else { continue };
                        // Including any held back for it: this is the file,
                        // and edits to the version before it are not.
                        server.held.remove(&path);
                        server.open.insert(path.clone(), version);
                        let params = json!({
                            "textDocument": {
                                "uri": file_uri(&path),
                                "languageId": open_id(language),
                                "version": version,
                                "text": text.to_string(),
                            }
                        });
                        send_notification(server, "textDocument/didOpen", params);
                    }

                    LspMessage::DidChange { path, language, root, version, text, changes } => {
                        // Coalesced, but the splices are *appended* rather than
                        // replaced: the newest text is the whole answer only if
                        // the whole batch is going as text. One of them arriving
                        // without splices makes the batch textual for good —
                        // half a description of how a file got here is worse
                        // than none.
                        let key = (language, root);
                        match pending.get_mut(&path) {
                            Some(batch) if batch.key == key => {
                                batch.version = version;
                                batch.text = text;
                                match (batch.changes.as_mut(), changes) {
                                    (Some(held), Some(more)) => held.extend(more),
                                    _ => batch.changes = None,
                                }
                            }
                            _ => {
                                pending.insert(path, Batch { key, version, text, changes });
                            }
                        }
                        // The first change of a batch decides when the batch
                        // goes; the ones after it ride along with it.
                        due.get_or_insert_with(|| Instant::now() + FLUSH_INTERVAL);
                    }

                    // The question is off. The reply is dropped by whoever
                    // asked either way; this is about the server, which is
                    // otherwise still working on it.
                    LspMessage::Cancel(request) => {
                        for server in servers.values_mut() {
                            let found = server.pending.lock().ok().and_then(|mut map| {
                                let id = map.iter().find(|(_, (r, _))| *r == request).map(|(id, _)| *id)?;
                                map.remove(&id);
                                Some(id)
                            });
                            if let Some(id) = found {
                                server.waiting.retain(|(_, waiting)| *waiting != id);
                                let _ = server.writer.send(json!({
                                    "jsonrpc": "2.0",
                                    "method": "$/cancelRequest",
                                    "params": { "id": id },
                                }));
                                break;
                            }
                        }
                    }

                    LspMessage::Settings { answer_timeout_ms, memory_mb } => {
                        tuning = Tuning {
                            timeout: (answer_timeout_ms > 0)
                                .then(|| Duration::from_millis(answer_timeout_ms)),
                            memory_mb: (memory_mb > 0)
                                .then_some(memory_mb),
                        };
                    }

                    LspMessage::Query { request, kind, path, language, root, line, character } => {
                        // Whatever is queued for this file goes first: an
                        // answer about text the server has not been told about
                        // yet is an answer about the wrong file.
                        flush_one(&mut servers, &mut pending, &path);
                        let Some(server) = ensure(&mut servers, (language, root), &self_tx, &actions, &tuning) else {
                            let _ = actions.send(Action::LspReply {
                                request,
                                reply: LspReply::Failed(format!("no server for {}", language.name())),
                            });
                            continue;
                        };
                        // A question it said it does not answer is a round trip
                        // to be told so. Only once it has said — before that
                        // the question waits with the rest.
                        if server.initialized && !provides(&server.caps, kind) {
                            let _ = actions.send(Action::LspReply {
                                request,
                                reply: LspReply::Failed(format!(
                                    "{} does not answer {}",
                                    server.command,
                                    kind.label()
                                )),
                            });
                            continue;
                        }
                        let id = server.next_id;
                        server.next_id += 1;
                        if let Ok(mut map) = server.pending.lock() {
                            map.insert(id, (request, kind));
                        }
                        // Every query but one is about a position. The one
                        // that is not is about the file, and a `position` in it
                        // would be a field the protocol does not define there.
                        let mut params = match kind {
                            Ask::Symbols => json!({
                                "textDocument": { "uri": file_uri(&path) },
                            }),
                            _ => json!({
                                "textDocument": { "uri": file_uri(&path) },
                                "position": { "line": line, "character": character },
                            }),
                        };
                        if kind == Ask::References {
                            params["context"] = json!({ "includeDeclaration": true });
                        }
                        let msg = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "method": kind.method(),
                            "params": params,
                        });
                        if server.initialized {
                            if let Some(timeout) = tuning.timeout {
                                server.waiting.push_back((Instant::now() + timeout, id));
                            }
                            let _ = server.writer.send(msg);
                        } else {
                            server.queued_queries.push((id, kind, msg));
                        }
                    }

                    LspMessage::DidSave { path, language, root } => {
                        flush_one(&mut servers, &mut pending, &path);
                        if let Some(server) = servers.get_mut(&(language, root)) {
                            send_notification(server, "textDocument/didSave", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::DidClose { path, language, root } => {
                        pending.remove(&path);
                        if let Some(server) = servers.get_mut(&(language, root)) {
                            server.open.remove(&path);
                            server.held.remove(&path);
                            send_notification(server, "textDocument/didClose", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::Internal(Internal::Initialized(key, caps)) => {
                        let language = key.0;
                        // The characters this server wants to be asked at:
                        // `.` for nearly everything, `::` for rust-analyzer,
                        // a quote for the servers that complete a path inside
                        // a string. Said once, when the server says what it
                        // can do, and read by the editor to decide whether a
                        // keystroke is worth a round trip — a list that only
                        // ever opened on a letter would never open after the
                        // dot, which is where completion earns its keep.
                        //
                        // Per language rather than per root, like the status
                        // beside it: two projects in one language are two
                        // copies of the same server and answer this the same.
                        let triggers: Vec<char> = caps
                            .get("completionProvider")
                            .and_then(|c| c.get("triggerCharacters"))
                            .and_then(|t| t.as_array())
                            .map(|list| {
                                list.iter()
                                    .filter_map(|c| c.as_str())
                                    .filter_map(|c| c.chars().next_back())
                                    .collect()
                            })
                            .unwrap_or_default();
                        if !triggers.is_empty() {
                            let _ = actions.send(Action::LspTriggers { language, chars: triggers });
                        }
                        if let Some(server) = servers.get_mut(&key) {
                            server.initialized = true;
                            server.incremental = sync_kind(&caps) == 2;
                            server.caps = caps;
                            let _ = server.writer.send(json!({
                                "jsonrpc": "2.0",
                                "method": "initialized",
                                "params": {},
                            }));
                            for msg in std::mem::take(&mut server.queued) {
                                let _ = server.writer.send(msg);
                            }
                            // Then the edits made while it was starting, in
                            // the form it has just asked for — after the
                            // `didOpen`s above, which are what they are edits
                            // to.
                            for (path, batch) in std::mem::take(&mut server.held) {
                                send_change(server, &path, batch);
                            }
                            // The questions asked while it was starting, now
                            // that there is an answer to whether it takes them.
                            for (id, kind, msg) in std::mem::take(&mut server.queued_queries) {
                                if provides(&server.caps, kind) {
                                    if let Some(timeout) = tuning.timeout {
                                        server.waiting.push_back((Instant::now() + timeout, id));
                                    }
                                    let _ = server.writer.send(msg);
                                    continue;
                                }
                                let asked = server.pending.lock().ok().and_then(|mut m| m.remove(&id));
                                if let Some((request, kind)) = asked {
                                    let _ = actions.send(Action::LspReply {
                                        request,
                                        reply: LspReply::Failed(format!(
                                            "{} does not answer {}",
                                            server.command,
                                            kind.label()
                                        )),
                                    });
                                }
                            }
                            let _ = actions.send(Action::LspStatusChanged {
                                language,
                                status: LspStatus::Running(server.command.clone()),
                            });
                        }
                    }

                    LspMessage::Internal(Internal::Working(key, what)) => {
                        let language = key.0;
                        let Some(server) = servers.get_mut(&key) else { continue };
                        // A server that is talking is not a server that has
                        // stopped: every question in flight gets its wait back,
                        // and the tally of unanswered ones is cleared. Without
                        // this the timeout kills exactly the servers that are
                        // being honest about taking a while.
                        if let Some(timeout) = tuning.timeout {
                            let deadline = Instant::now() + timeout;
                            for (at, _) in server.waiting.iter_mut() {
                                *at = deadline;
                            }
                        }
                        server.silent = 0;
                        let _ = actions.send(Action::LspStatusChanged {
                            language,
                            status: match what {
                                Some(what) => LspStatus::Working(what),
                                None => LspStatus::Running(server.command.clone()),
                            },
                        });
                    }

                    // What changed on disk, for the servers that care: a branch
                    // switched under the editor, a dependency installed. Only
                    // the files the tree is already watching, which is what
                    // there is — nothing here starts watching anything, and a
                    // server that wants to know about a whole tree has to watch
                    // it itself.
                    LspMessage::Watched(paths) => {
                        if servers.is_empty() {
                            continue;
                        }
                        let events: Vec<Value> = paths
                            .iter()
                            .map(|path| {
                                // 1 created, 2 changed, 3 deleted. The stat is
                                // here rather than at the caller because here
                                // is off the UI thread, and it is one per
                                // change actually reported.
                                let kind = if path.exists() { 2 } else { 3 };
                                json!({ "uri": file_uri(path), "type": kind })
                            })
                            .collect();
                        if events.is_empty() {
                            continue;
                        }
                        for server in servers.values_mut() {
                            send_notification(
                                server,
                                "workspace/didChangeWatchedFiles",
                                json!({ "changes": events }),
                            );
                        }
                    }

                    LspMessage::Internal(Internal::Exited(key, why)) => {
                        let had_files = servers
                            .remove(&key)
                            .is_some_and(|server| !server.open.is_empty());
                        // A crash is not the end of the server, it is the end
                        // of *that* process: the files are still open in the
                        // editor and the user is still typing in them. Unless
                        // it is dying as fast as it starts — a file that makes
                        // tsserver run out of heap makes it run out again the
                        // moment we hand it back, and a respawn loop is worse
                        // than no server at all.
                        let now = Instant::now();
                        let strikes = match crashes.get(&key) {
                            Some((at, n)) if now.duration_since(*at) < CRASH_WINDOW => n + 1,
                            _ => 1,
                        };
                        crashes.insert(key.clone(), (now, strikes));
                        let _ = actions.send(Action::LspStatusChanged {
                            language: key.0,
                            status: LspStatus::Failed(why),
                        });
                        let _ = actions.send(Action::LspServerLost {
                            language: key.0,
                            root: key.1,
                            reopen: had_files && strikes <= MAX_CRASHES,
                        });
                    }
                }
            }
            recv(flush) -> _ => {
                due = None;
                if !pending.is_empty() {
                    let batch: Vec<_> = pending.drain().collect();
                    for (path, batch) in batch {
                        let Some(server) = servers.get_mut(&batch.key) else { continue };
                        if !server.open.contains_key(&path) { continue }
                        server.open.insert(path.clone(), batch.version);
                        send_change(server, &path, batch);
                    }
                }
            }
            // Questions that have gone unanswered long enough to say so. A
            // server that answers nothing and dies of nothing is the one
            // failure the editor could not see: the popup never opened, the
            // status line said "hover…" for the rest of the afternoon.
            recv(overdue) -> _ => {
                let now = Instant::now();
                let mut wedged: Vec<Key> = Vec::new();
                for (key, server) in servers.iter_mut() {
                    while server.waiting.front().is_some_and(|(at, _)| *at <= now) {
                        let (_, id) = server.waiting.pop_front().expect("just looked at it");
                        // Answered, and this is only the deadline outliving the
                        // reply: the reader takes it out of the map as it lands,
                        // which is the one place the two threads meet.
                        let Some((request, kind)) = server.pending.lock().ok().and_then(|mut m| m.remove(&id))
                        else {
                            server.silent = 0;
                            continue;
                        };
                        server.silent += 1;
                        let _ = actions.send(Action::LspReply {
                            request,
                            reply: LspReply::Failed(format!(
                                "{} did not answer the {}",
                                server.command,
                                kind.label()
                            )),
                        });
                    }
                    if server.silent >= MAX_SILENT {
                        wedged.push(key.clone());
                    }
                }
                // Killed, which the reader sees as the end of stdout and
                // reports as a crash — so the files come back on its
                // replacement by the one path that does that.
                for key in wedged {
                    if let Some(server) = servers.get_mut(&key) {
                        let _ = server.child.kill();
                    }
                }
            }
        }
    }

    for (_, mut server) in servers.drain() {
        let _ = server.writer.send(json!({
            "jsonrpc": "2.0", "id": 9999, "method": "shutdown", "params": null
        }));
        let _ = server
            .writer
            .send(json!({ "jsonrpc": "2.0", "method": "exit", "params": null }));
        std::thread::sleep(Duration::from_millis(50));
        let _ = server.child.kill();
    }
}

fn flush_one(servers: &mut HashMap<Key, Server>, pending: &mut HashMap<PathBuf, Batch>, path: &Path) {
    if let Some(batch) = pending.remove(path) {
        if let Some(server) = servers.get_mut(&batch.key) {
            server.open.insert(path.to_path_buf(), batch.version);
            send_change(server, path, batch);
        }
    }
}

/// One `didChange`, said the way this server asked to be told.
///
/// The splices when it takes them, and the whole text when it does not — or
/// when what is in hand does not account for how the file got here, which is
/// what a reload looks like from this side. A server that has not answered
/// `initialize` yet has not said which it wants, so the batch waits as a
/// batch: rendering it now would send the whole file to a server that was
/// about to ask for the splices, which is every server's first edit.
fn send_change(server: &mut Server, path: &Path, batch: Batch) {
    if !server.initialized {
        match server.held.get_mut(path) {
            Some(held) => {
                held.version = batch.version;
                held.text = batch.text;
                match (held.changes.as_mut(), batch.changes) {
                    (Some(ours), Some(more)) => ours.extend(more),
                    _ => held.changes = None,
                }
            }
            None => {
                server.held.insert(path.to_path_buf(), batch);
            }
        }
        return;
    }
    let changes = match (server.incremental, &batch.changes) {
        (true, Some(changes)) => changes
            .iter()
            .map(|c| {
                json!({
                    "range": {
                        "start": { "line": c.line, "character": c.start_u16 },
                        "end": { "line": c.end_line, "character": c.end_u16 },
                    },
                    "text": c.text,
                })
            })
            .collect::<Vec<_>>(),
        _ => vec![json!({ "text": batch.text.to_string() })],
    };
    send_notification(
        server,
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": file_uri(path), "version": batch.version },
            "contentChanges": changes,
        }),
    );
}

/// What a server said it does with a `didChange`: `2` is the splices, anything
/// else is the whole file. Both spellings the protocol allows — a number, or
/// an object with the number in it — and the careful answer when it said
/// nothing, since a server that never mentions it is a server that has not
/// promised to understand a range.
fn sync_kind(caps: &Value) -> u64 {
    match caps.get("textDocumentSync") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(1),
        Some(Value::Object(o)) => o.get("change").and_then(|c| c.as_u64()).unwrap_or(1),
        _ => 1,
    }
}

/// Whether a server answers this kind of question at all, by what it said in
/// its `initialize` reply. A provider is a boolean or the options it takes.
///
/// Only an explicit *no* is a no. Absent is not "it cannot": a server may
/// register a capability later (`client/registerCapability`), and several
/// under-declare what they will happily answer — so silence here is silence,
/// and the question goes anyway. The round trip that costs is the one to a
/// server that has said it does not do this, and that is the one this skips;
/// anything else comes back empty or as an error, which is answered already.
fn provides(caps: &Value, kind: Ask) -> bool {
    let field = match kind {
        Ask::Hover => "hoverProvider",
        Ask::Definition => "definitionProvider",
        Ask::TypeDefinition => "typeDefinitionProvider",
        Ask::Implementation => "implementationProvider",
        Ask::Declaration => "declarationProvider",
        Ask::References => "referencesProvider",
        Ask::Symbols => "documentSymbolProvider",
        Ask::Occurrences => "documentHighlightProvider",
        Ask::Complete => "completionProvider",
    };
    !matches!(caps.get(field), Some(Value::Bool(false)))
}

fn send_notification(server: &mut Server, method: &str, params: Value) {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if server.initialized {
        let _ = server.writer.send(msg);
    } else {
        server.queued.push(msg);
    }
}

fn ensure<'a>(
    servers: &'a mut HashMap<Key, Server>,
    key: Key,
    self_tx: &Sender<LspMessage>,
    actions: &Sender<Action>,
    tuning: &Tuning,
) -> Option<&'a mut Server> {
    if servers.contains_key(&key) {
        return servers.get_mut(&key);
    }
    let (language, workspace) = (key.0, key.1.clone());
    let workspace = workspace.as_deref();
    let specs = specs_for(language);
    if specs.is_empty() {
        let _ = actions.send(Action::LspStatusChanged {
            language,
            status: LspStatus::NotConfigured,
        });
        return None;
    }

    let _ = actions.send(Action::LspStatusChanged {
        language,
        status: LspStatus::Starting(specs[0].command.clone()),
    });

    // Down the list until one of them is installed. Only "not found" moves on:
    // a server that exists and failed for its own reasons is the answer, and
    // silently falling through to a different one would hide that.
    let mut child = None;
    let mut spec_command = specs[0].command.clone();
    let mut last_error: Option<LspStatus> = None;
    for spec in &specs {
        // What we installed for ourselves, else what `PATH` has.
        let mut command = Command::new(resolve(&spec.command));
        command
            .args(&spec.args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Our own bin directories come first on the child's PATH, so a server
        // that shells out to a sibling finds the one installed beside it.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = crate::user::server_bin_dirs();
        if let Ok(joined) = std::env::join_paths(dirs.into_iter().chain(std::env::split_paths(&path)))
        {
            command.env("PATH", joined);
        }
        if let Some(root) = workspace {
            command.current_dir(root);
        }
        match command.spawn() {
            Ok(c) => {
                spec_command = spec.command.clone();
                child = Some(c);
                break;
            }
            // Name every server that was tried, not just the first: "install
            // this one" is bad advice when any of three would have done.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                last_error = Some(LspStatus::NotInstalled(
                    specs
                        .iter()
                        .map(|s| s.command.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                ));
            }
            Err(e) => {
                last_error = Some(LspStatus::Failed(e.to_string()));
                break;
            }
        }
    }
    let Some(mut child) = child else {
        let status = last_error.unwrap_or_else(|| {
            LspStatus::NotInstalled(
                specs
                    .iter()
                    .map(|s| s.command.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            )
        });
        let _ = actions.send(Action::LspStatusChanged { language, status });
        return None;
    };

    let stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    // Drain stderr so a chatty server can never fill its pipe and block, but
    // keep the tail: when a server dies on startup, that text is the only thing
    // that explains why.
    let stderr_tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = Arc::clone(&stderr_tail);
        std::thread::spawn(move || {
            let mut sink = BufReader::new(stderr);
            let mut buf = [0u8; 4096];
            while let Ok(n) = sink.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut tail) = tail.lock() {
                    tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                    let len = tail.chars().count();
                    if len > 600 {
                        *tail = tail.chars().skip(len - 600).collect();
                    }
                }
            }
        });
    }

    let writer = spawn_writer(stdin);
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let reader_tx = self_tx.clone();
    let reader_actions = actions.clone();
    let reader_writer = writer.clone();
    let reader_tail = Arc::clone(&stderr_tail);
    let reader_pending = Arc::clone(&pending);
    let reader_key = key.clone();
    std::thread::Builder::new()
        .name(format!("lsp-reader-{}", language.name()))
        .spawn(move || {
            read_loop(
                stdout,
                reader_key,
                reader_tx,
                reader_actions,
                reader_writer,
                reader_tail,
                reader_pending,
            )
        })
        .ok()?;

    let root_uri = workspace.map(dir_uri);
    // What a server wants said at startup, when it is not the same for all of
    // them. Only one so far: tsserver decides how much memory it may use from
    // what it is told here, and left to itself on a big enough project it
    // decides to use all of it and node aborts — which is the crash this
    // editor has actually seen.
    let options = match (spec_command.contains("typescript-language-server"), tuning.memory_mb) {
        (true, Some(mb)) => json!({ "maxTsServerMemory": mb }),
        _ => Value::Null,
    };
    let _ = writer.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "clientInfo": { "name": "text-editor", "version": env!("CARGO_PKG_VERSION") },
            "initializationOptions": options,
            "rootUri": root_uri,
            "workspaceFolders": workspace.map(|w| json!([{
                "uri": dir_uri(w),
                "name": w.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            }])),
            "capabilities": {
                "textDocument": {
                    "synchronization": { "didSave": true, "dynamicRegistration": false },
                    "publishDiagnostics": { "relatedInformation": false },
                    // Markdown, because the popup parses it: a signature in a
                    // fenced block is what gets syntax highlighting.
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    // `linkSupport` off: a plain `Location` is all the popup
                    // needs, and it is the one shape every server can produce.
                    "definition": { "linkSupport": false },
                    "typeDefinition": { "linkSupport": false },
                    "implementation": { "linkSupport": false },
                    "declaration": { "linkSupport": false },
                    "references": { "dynamicRegistration": false },
                    // What could be typed here. `snippetSupport` is on because
                    // several servers offer a bare name without it and the
                    // call with its arguments with it, and the arguments are
                    // most of the answer — `state::completion` flattens the
                    // tab stops it cannot honour and selects the first of
                    // them, which is what makes the placeholder something to
                    // type over. No `documentationFormat`: a list of rows is
                    // not where a paragraph is read, and the hover is one
                    // keystroke away.
                    "completion": {
                        "dynamicRegistration": false,
                        // No `contextSupport`, so no `context` is sent with
                        // the request. It would say which character set the
                        // list off, and every server treats a request without
                        // one as the user having asked for it outright — which
                        // is the answer that is never wrong. What the trigger
                        // characters are actually *for* here is deciding
                        // whether to ask at all, and that is this side's
                        // question: see `Action::LspTriggers`.
                        "contextSupport": false,
                        "completionItem": {
                            "snippetSupport": true,
                            "deprecatedSupport": true,
                            "preselectSupport": true,
                            // The two ranges of an `InsertReplaceEdit`, of
                            // which this client takes the insert half: see
                            // `parse_completions`.
                            "insertReplaceSupport": true,
                        },
                    },
                },
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true,
                    // We tell servers what the watcher already saw. Not
                    // dynamic: what is watched is what is on screen (the
                    // sidebar's open folders), which is not a thing a server
                    // gets to ask for — it would be asking for a recursive
                    // watch on the project, and there is not one to give.
                    "didChangeWatchedFiles": { "dynamicRegistration": false },
                },
                // Every position in every message here — a caret, a splice, a
                // squiggle — is counted in UTF-16 code units, because that is
                // what the protocol counted before it offered a choice. Saying
                // so is the whole point: a 3.17 server that would rather use
                // UTF-8 now knows not to, instead of assuming.
                "general": { "positionEncodings": ["utf-16"] },
            },
        }
    }));

    servers.insert(
        key.clone(),
        Server {
            child,
            writer,
            command: spec_command,
            initialized: false,
            queued: Vec::new(),
            held: HashMap::new(),
            queued_queries: Vec::new(),
            open: HashMap::new(),
            pending,
            caps: Value::Null,
            incremental: false,
            waiting: std::collections::VecDeque::new(),
            silent: 0,
            next_id: 100,
        },
    );
    servers.get_mut(&key)
}

/// A dedicated writer thread: a server that stops reading its stdin must never
/// block the supervisor.
fn spawn_writer(mut stdin: ChildStdin) -> Sender<Value> {
    let (tx, rx) = crossbeam_channel::unbounded::<Value>();
    std::thread::spawn(move || {
        while let Ok(msg) = rx.recv() {
            let body = msg.to_string();
            if write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).is_err() {
                break;
            }
            if stdin.flush().is_err() {
                break;
            }
        }
    });
    tx
}

fn read_loop(
    stdout: std::process::ChildStdout,
    key: Key,
    supervisor: Sender<LspMessage>,
    actions: Sender<Action>,
    writer: Sender<Value>,
    stderr_tail: Arc<Mutex<String>>,
    pending: Pending,
) {
    // Give the stderr drain a moment to catch a startup failure message.
    let why = |fallback: &str| -> String {
        std::thread::sleep(Duration::from_millis(120));
        let tail = stderr_tail
            .lock()
            .map(|t| t.trim().to_string())
            .unwrap_or_default();
        let last = tail.lines().rev().find(|l| !l.trim().is_empty());
        match last {
            Some(line) => line.trim().to_string(),
            None => fallback.to_string(),
        }
    };
    let mut reader = BufReader::new(stdout);
    loop {
        // Headers.
        let mut length: Option<usize> = None;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                        key,
                        why("server closed stdout"),
                    )));
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = supervisor
                        .send(LspMessage::Internal(Internal::Exited(key, why(&e.to_string()))));
                    return;
                }
            }
            let trimmed = line.trim_end();
            if trimmed.is_empty() {
                break;
            }
            if let Some(rest) = trimmed
                .strip_prefix("Content-Length:")
                .or_else(|| trimmed.strip_prefix("content-length:"))
            {
                length = rest.trim().parse().ok();
            }
        }

        let Some(len) = length else { continue };
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).is_err() {
            let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                key,
                why("truncated message"),
            )));
            return;
        }
        let Ok(msg) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };

        let method = msg.get("method").and_then(|m| m.as_str());
        let id = msg.get("id").cloned();

        match (method, &id) {
            // Response to our `initialize`. What it can do comes with it, and
            // is the difference between asking it what it answers and finding
            // out by being refused.
            (None, Some(id)) if id == &json!(1) => {
                let caps = msg
                    .get("result")
                    .and_then(|r| r.get("capabilities"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let _ = supervisor.send(LspMessage::Internal(Internal::Initialized(
                    key.clone(),
                    caps,
                )));
            }
            // A response to a query of ours. Anything we did not ask for is
            // not ours to answer, and the map is what tells the two apart.
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { continue };
                let Some((request, kind)) = pending.lock().ok().and_then(|mut m| m.remove(&id))
                else {
                    continue;
                };
                let reply = match msg.get("error") {
                    Some(error) => LspReply::Failed(
                        error
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("request failed")
                            .to_string(),
                    ),
                    None => {
                        let result = msg.get("result").unwrap_or(&Value::Null);
                        match kind {
                            Ask::Hover => match parse_hover(result) {
                                Some(text) => LspReply::Hover(text),
                                None => LspReply::Empty,
                            },
                            Ask::Symbols => {
                                let symbols = parse_symbols(result);
                                match symbols.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Symbols(symbols),
                                }
                            }
                            Ask::Occurrences => {
                                let ranges = parse_ranges(result);
                                match ranges.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Ranges(ranges),
                                }
                            }
                            Ask::Complete => {
                                let (items, incomplete) = parse_completions(result);
                                match items.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Completions { items, incomplete },
                                }
                            }
                            _ => {
                                let locations = parse_locations(result);
                                if locations.is_empty() {
                                    LspReply::Empty
                                } else {
                                    LspReply::Locations(locations)
                                }
                            }
                        }
                    }
                };
                let _ = actions.send(Action::LspReply { request, reply });
            }
            (Some("textDocument/publishDiagnostics"), _) => {
                if let Some(params) = msg.get("params") {
                    if let Some((path, version, items)) = parse_diagnostics(params) {
                        let _ = actions.send(Action::Diagnostics { path, version, items });
                    }
                }
            }
            // What it is busy with. `begin` and `report` carry a title and a
            // message between them — "Indexing", "38/912" — and `end` says it
            // is over; anything else in the value is for a progress bar this
            // editor does not have.
            (Some("$/progress"), _) => {
                let value = msg.get("params").and_then(|p| p.get("value"));
                let kind = value.and_then(|v| v.get("kind")).and_then(|k| k.as_str());
                let word = |field: &str| {
                    value
                        .and_then(|v| v.get(field))
                        .and_then(|t| t.as_str())
                        .map(str::to_string)
                        .filter(|t| !t.trim().is_empty())
                };
                let what = match kind {
                    Some("end") => None,
                    _ => Some(match (word("title"), word("message")) {
                        (Some(title), Some(message)) => format!("{title}: {message}"),
                        (Some(one), None) | (None, Some(one)) => one,
                        (None, None) => "working".to_string(),
                    }),
                };
                let _ = supervisor.send(LspMessage::Internal(Internal::Working(key.clone(), what)));
            }
            // A server with something to say to the user. Errors and warnings
            // are the user's business — a project that will not load, a
            // toolchain that is missing; `info` and `log` are the server
            // talking to its own developers, and go nowhere.
            (Some("window/showMessage"), _) => {
                let params = msg.get("params");
                let level = params.and_then(|p| p.get("type")).and_then(|t| t.as_u64());
                let text = params
                    .and_then(|p| p.get("message"))
                    .and_then(|m| m.as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if matches!(level, Some(1) | Some(2)) && !text.is_empty() {
                    let _ = actions.send(Action::Error(format!("{}: {text}", key.0.name())));
                }
            }
            // Server-to-client request: it will wait forever if we stay silent.
            (Some(m), Some(id)) => {
                let result = match m {
                    "workspace/configuration" => {
                        let n = msg
                            .get("params")
                            .and_then(|p| p.get("items"))
                            .and_then(|i| i.as_array())
                            .map(|a| a.len())
                            .unwrap_or(1);
                        Value::Array(vec![Value::Null; n])
                    }
                    // The folder this server was started for. Null here is
                    // "the client has no folders", which is a thing we told it
                    // otherwise in `initialize`: a server asking again should
                    // hear the same answer, not a different one.
                    "workspace/workspaceFolders" => match &key.1 {
                        Some(root) => json!([{
                            "uri": dir_uri(root),
                            "name": root
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        }]),
                        None => Value::Null,
                    },
                    _ => Value::Null,
                };
                let _ = writer.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
            _ => {}
        }
    }
}

/// `CompletionList` or a bare array of items, into the rows a list is made of.
///
/// The protocol has accumulated three ways to say what a row inserts — the
/// label, `insertText`, and a `textEdit` carrying its own range — and two
/// shapes of the last one (`TextEdit`, and the `InsertReplaceEdit` that offers
/// a second range for eating the word the caret is inside). They collapse to
/// two answers here: the string that goes in, and where the run it replaces
/// begins. Everything else about the item is dropped rather than carried, for
/// the reason [`Completion`] gives.
fn parse_completions(result: &Value) -> (Vec<Completion>, bool) {
    let (array, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(list) => (
            list.get("items").and_then(|i| i.as_array()).map(|a| a.as_slice()).unwrap_or(&[]),
            list.get("isIncomplete").and_then(|i| i.as_bool()).unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let text = |value: Option<&Value>| -> Option<String> {
        value.and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.is_empty())
    };
    let items = array
        .iter()
        .filter_map(|item| {
            let label = text(item.get("label"))?;
            // A `textEdit` says both what goes in and what it goes in place
            // of. The `insert` range is the one to take from an
            // `InsertReplaceEdit`: `replace` covers the rest of the word the
            // caret is standing in, and eating text to the *right* of the
            // caret is not what typing a name does.
            let edit = item.get("textEdit");
            let range = edit
                .and_then(|e| e.get("insert").or_else(|| e.get("range")))
                .and_then(|r| r.get("start"))
                .and_then(|start| Some((
                    start.get("line")?.as_u64()? as usize,
                    start.get("character")?.as_u64()? as usize,
                )));
            let insert = text(edit.and_then(|e| e.get("newText")))
                .or_else(|| text(item.get("insertText")))
                .unwrap_or_else(|| label.clone());
            let extra = item
                .get("additionalTextEdits")
                .and_then(|e| e.as_array())
                .map(|edits| edits.iter().filter_map(one_edit).collect())
                .unwrap_or_default();
            Some(Completion {
                filter: text(item.get("filterText")).unwrap_or_else(|| label.clone()),
                sort: text(item.get("sortText")).unwrap_or_else(|| label.clone()),
                detail: text(item.get("detail")).unwrap_or_default(),
                kind: item.get("kind").and_then(|k| k.as_u64()).unwrap_or(0) as u32,
                snippet: item.get("insertTextFormat").and_then(|f| f.as_u64()) == Some(2),
                // Both spellings: `deprecated` is the old one and still what
                // several servers send, `tags` carrying a `1` is the new.
                deprecated: item.get("deprecated").and_then(|d| d.as_bool()).unwrap_or(false)
                    || item
                        .get("tags")
                        .and_then(|t| t.as_array())
                        .is_some_and(|tags| tags.iter().any(|t| t.as_u64() == Some(1))),
                preselect: item.get("preselect").and_then(|p| p.as_bool()).unwrap_or(false),
                start: range,
                label,
                insert,
                extra,
            })
        })
        .collect();
    (items, incomplete)
}

/// One `TextEdit`: the span it covers and what goes in its place.
fn one_edit(value: &Value) -> Option<(Span, String)> {
    let range = value.get("range")?;
    let at = |end: &str, field: &str| -> Option<usize> {
        Some(range.get(end)?.get(field)?.as_u64()? as usize)
    };
    Some((
        Span {
            line: at("start", "line")?,
            character: at("start", "character")?,
            end_line: at("end", "line")?,
            end_character: at("end", "character")?,
        },
        value.get("newText")?.as_str()?.to_string(),
    ))
}

/// `Hover.contents`, in all three shapes the protocol has accumulated:
/// `MarkupContent`, a `MarkedString`, or an array of either. Everything is
/// normalised to markdown, so the popup has one thing to parse — a plain
/// `MarkedString` with a language becomes the fenced block it means.
fn parse_hover(result: &Value) -> Option<String> {
    fn one(value: &Value, out: &mut String) {
        let piece = match value {
            Value::String(s) => s.clone(),
            Value::Object(map) => match (map.get("kind"), map.get("value"), map.get("language")) {
                // MarkupContent: already markdown (or plain text, which reads
                // as markdown well enough).
                (Some(_), Some(Value::String(v)), _) => v.clone(),
                (None, Some(Value::String(v)), Some(Value::String(lang))) => {
                    format!("```{lang}\n{v}\n```")
                }
                (_, Some(Value::String(v)), _) => v.clone(),
                _ => return,
            },
            _ => return,
        };
        if piece.trim().is_empty() {
            return;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(piece.trim_end());
    }

    let contents = result.get("contents")?;
    let mut out = String::new();
    match contents {
        Value::Array(items) => {
            for item in items {
                one(item, &mut out);
            }
        }
        other => one(other, &mut out),
    }
    (!out.trim().is_empty()).then_some(out)
}

/// `DocumentSymbol[]` or `SymbolInformation[]` — one flat list either way.
///
/// The protocol has two answers to the same question and servers pick either.
/// The modern one is a tree, each node carrying a `range` (the whole
/// declaration) and a `selectionRange` (its name); the older one is a flat list
/// of `SymbolInformation`, whose place is a `location` and whose nesting, if
/// any, is a `containerName` string. Both become the same list of [`Symbol`]s
/// here, so nothing downstream has to know which kind of server it is talking
/// to.
///
/// The tree is flattened in document order, parents before children, with the
/// depth recorded — which is what a list of rows can show and a tree cannot.
/// Recursion is bounded by the nesting of the file's own declarations, not by
/// its length: a file of ten thousand functions is ten thousand siblings at
/// depth zero.
fn parse_symbols(result: &Value) -> Vec<Symbol> {
    fn point(value: Option<&Value>) -> (usize, usize) {
        let line = value
            .and_then(|p| p.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let character = value
            .and_then(|p| p.get("character"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        (line, character)
    }

    fn walk(items: &[Value], depth: usize, out: &mut Vec<Symbol>) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            // The name's own range where the server gives one, the whole
            // declaration where it does not, and a `SymbolInformation`'s
            // `location.range` when it is one of those. What this is for is
            // landing the caret on the name, so the narrowest range wins.
            let range = item
                .get("selectionRange")
                .or_else(|| item.get("range"))
                .or_else(|| item.get("location").and_then(|l| l.get("range")));
            let (line, character) = point(range.and_then(|r| r.get("start")));
            let (end_line, end_character) = point(range.and_then(|r| r.get("end")));
            out.push(Symbol {
                name: name.to_string(),
                detail: item
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                kind: item.get("kind").and_then(Value::as_u64).unwrap_or(0) as u32,
                line,
                character,
                end_line,
                end_character,
                depth,
            });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, depth + 1, out);
            }
        }
    }

    let mut out = Vec::new();
    if let Some(items) = result.as_array() {
        walk(items, 0, &mut out);
    }
    out
}

/// `Location`, `Location[]` or `LocationLink[]` — one list of places either way.
/// What `documentHighlight` answers: an array of `{ range, kind }`, where the
/// kind says read, write or plain text. The kind is dropped — the underline is
/// one colour, because "this name, here too" is the whole message, and three
/// colours under a line of code is a legend to learn rather than a thing to
/// see.
///
/// Sorted by where they start, so the ones on screen are a contiguous slice
/// found by binary search rather than a list scanned every frame.
fn parse_ranges(result: &Value) -> Vec<Span> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    let number = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut out: Vec<Span> = items
        .iter()
        .filter_map(|item| {
            // A `range` of its own, or the highlight *is* the range: servers
            // have answered both, and the second costs one `or_else`.
            let range = item.get("range").unwrap_or(item);
            let (start, end) = (range.get("start")?, range.get("end")?);
            Some(Span {
                line: number(start.get("line")),
                character: number(start.get("character")),
                end_line: number(end.get("line")),
                end_character: number(end.get("character")),
            })
        })
        .collect();
    out.sort_by_key(|span| (span.line, span.character));
    out
}

fn parse_locations(result: &Value) -> Vec<Loc> {
    fn one(value: &Value, out: &mut Vec<Loc>) {
        // A LocationLink spells its target differently; prefer the selection
        // range, which is the name rather than the whole body.
        let (uri, range) = match value.get("targetUri") {
            Some(uri) => (
                uri,
                value
                    .get("targetSelectionRange")
                    .or_else(|| value.get("targetRange")),
            ),
            None => (
                match value.get("uri") {
                    Some(uri) => uri,
                    None => return,
                },
                value.get("range"),
            ),
        };
        let Some(path) = uri.as_str().and_then(uri_to_path) else {
            return;
        };
        let start = range.and_then(|r| r.get("start"));
        out.push(Loc {
            path,
            line: start
                .and_then(|s| s.get("line"))
                .and_then(|l| l.as_u64())
                .unwrap_or(0) as usize,
            character: start
                .and_then(|s| s.get("character"))
                .and_then(|c| c.as_u64())
                .unwrap_or(0) as usize,
        });
    }

    let mut out = Vec::new();
    match result {
        Value::Array(items) => {
            for item in items {
                one(item, &mut out);
            }
        }
        Value::Object(_) => one(result, &mut out),
        _ => {}
    }
    out
}

fn parse_diagnostics(params: &Value) -> Option<(PathBuf, Option<u64>, Vec<Diagnostic>)> {
    let uri = params.get("uri")?.as_str()?;
    let path = uri_to_path(uri)?;
    // Which version of the file this is an opinion about, when the server says
    // — it is the one thing that tells an answer about the text on screen from
    // an answer about text that has been typed over since.
    let version = params.get("version").and_then(|v| v.as_u64());
    let items = params.get("diagnostics")?.as_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let range = item.get("range")?;
        let start = range.get("start")?;
        let end = range.get("end")?;
        out.push(Diagnostic {
            line: start.get("line")?.as_u64().unwrap_or(0) as usize,
            start_u16: start.get("character")?.as_u64().unwrap_or(0) as usize,
            end_line: end.get("line")?.as_u64().unwrap_or(0) as usize,
            end_u16: end.get("character")?.as_u64().unwrap_or(0) as usize,
            severity: match item.get("severity").and_then(|s| s.as_u64()).unwrap_or(1) {
                1 => Severity::Error,
                2 => Severity::Warning,
                3 => Severity::Info,
                _ => Severity::Hint,
            },
            message: item
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or_default()
                .to_string(),
            source: item
                .get("source")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
        });
    }
    // Sorted here, on the worker, because everything that reads them wants
    // them in this order: the gutter marks are the ones in the span of lines on
    // screen, found by binary search, and "the next problem after the caret" is
    // the one after the caret's line. A server publishes in whatever order it
    // found them, and sorting once per publish off the UI thread is what keeps
    // both of those proportional to the answer rather than to the file's
    // problems. Severity second, so the worst on a line is the first of them.
    out.sort_by_key(|d| (d.line, d.start_u16, d.severity));
    Some((path, version, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a server says it does with a `didChange`, in both spellings the
    /// protocol allows — and the careful answer when it does not say, since a
    /// server that never mentions ranges has not promised to understand one.
    #[test]
    fn a_server_is_told_the_splices_only_when_it_asked_for_them() {
        assert_eq!(sync_kind(&json!({ "textDocumentSync": 2 })), 2);
        assert_eq!(sync_kind(&json!({ "textDocumentSync": { "change": 2 } })), 2);
        assert_eq!(sync_kind(&json!({ "textDocumentSync": { "openClose": true } })), 1);
        assert_eq!(sync_kind(&json!({ "textDocumentSync": 1 })), 1);
        assert_eq!(sync_kind(&json!({})), 1);
        assert_eq!(sync_kind(&Value::Null), 1);
    }

    /// A question a server said it does not answer is not worth a round trip.
    /// Saying nothing is not saying no, though: capabilities can be registered
    /// after `initialize`, and a server that under-declares still answers.
    #[test]
    fn a_server_is_only_refused_what_it_said_it_does_not_do() {
        let caps = json!({
            "hoverProvider": true,
            "referencesProvider": false,
            "documentSymbolProvider": { "label": "things" },
        });
        assert!(provides(&caps, Ask::Hover));
        assert!(provides(&caps, Ask::Symbols), "options are a yes");
        assert!(!provides(&caps, Ask::References), "and false is the only no");
        assert!(provides(&caps, Ask::Definition), "absent is not refused");
        assert!(provides(&Value::Null, Ask::Hover), "nor is a server that said nothing");
    }

    /// Two shapes of the same answer, one flat list out.
    ///
    /// `documentSymbol` may come back as a tree of `DocumentSymbol` or as a
    /// flat list of the older `SymbolInformation`, and servers in the wild send
    /// both. The tree is flattened in document order with the nesting recorded,
    /// and either way the range taken is the *name* — that is what a jump lands
    /// on and what gets marked once it has.
    #[test]
    fn document_symbols_flatten_whichever_shape_they_arrive_in() {
        let range = |line: usize, from: usize, to: usize| {
            json!({
                "start": { "line": line, "character": from },
                "end": { "line": line, "character": to },
            })
        };
        let tree = json!([{
            "name": "Shape", "kind": 5,
            "range": range(0, 0, 40),
            "selectionRange": range(0, 6, 11),
            "children": [{
                "name": "area", "kind": 6, "detail": "() -> f32",
                "range": range(2, 4, 30),
                "selectionRange": range(2, 7, 11),
            }],
        }]);
        let out = parse_symbols(&tree);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].name, "Shape");
        assert_eq!((out[0].depth, out[0].line, out[0].character), (0, 0, 6));
        assert_eq!(out[1].name, "area");
        assert_eq!(out[1].detail, "() -> f32");
        // The child follows its parent, and the range is the name's, not the
        // whole declaration's.
        assert_eq!((out[1].depth, out[1].line, out[1].character), (1, 2, 7));
        assert_eq!(out[1].end_character, 11);

        // The older shape: no children, and the place is inside a `location`.
        let flat = json!([{
            "name": "main", "kind": 12,
            "location": { "uri": "file:///x.rs", "range": range(9, 3, 7) },
        }]);
        let out = parse_symbols(&flat);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].name.as_str(), out[0].line, out[0].depth), ("main", 9, 0));

        // Anything else is no symbols rather than a panic.
        assert!(parse_symbols(&Value::Null).is_empty());
    }

    /// The three ways a server says what a row inserts, and the two shapes of
    /// the list holding them.
    #[test]
    fn completions_come_out_of_every_shape_the_protocol_has() {
        // A bare array is a complete list.
        let (items, incomplete) = parse_completions(&json!([{ "label": "len" }]));
        assert_eq!(items.len(), 1);
        assert!(!incomplete);
        // The label stands in for everything the item did not say.
        assert_eq!(items[0].insert, "len");
        assert_eq!(items[0].filter, "len");
        assert_eq!(items[0].sort, "len");

        let (items, incomplete) = parse_completions(&json!({
            "isIncomplete": true,
            "items": [
                { "label": "push", "insertText": "push($0)", "insertTextFormat": 2, "kind": 2 },
                {
                    "label": "#[derive]",
                    "filterText": "derive",
                    "sortText": "0001",
                    "detail": "attribute",
                    "textEdit": {
                        "insert": { "start": { "line": 3, "character": 4 }, "end": { "line": 3, "character": 6 } },
                        "replace": { "start": { "line": 3, "character": 4 }, "end": { "line": 3, "character": 9 } },
                        "newText": "#[derive($1)]",
                    },
                    "additionalTextEdits": [{
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 0 },
                        },
                        "newText": "use std::io;\n",
                    }],
                },
                { "label": "old", "tags": [1] },
            ],
        }));
        assert!(incomplete, "the server wants asking again");
        assert_eq!(items.len(), 3);
        assert!(items[0].snippet);
        assert_eq!(items[0].insert, "push($0)");
        // The edit says both what goes in and where the run it replaces
        // starts — the *insert* range, never the one that eats the rest of
        // the word.
        assert_eq!(items[1].insert, "#[derive($1)]");
        assert_eq!(items[1].start, Some((3, 4)));
        assert_eq!(items[1].filter, "derive");
        assert_eq!(items[1].detail, "attribute");
        assert_eq!(items[1].extra.len(), 1, "the import it needs comes with it");
        // Both spellings of "do not use this any more".
        assert!(items[2].deprecated);
        assert!(!items[0].deprecated);

        // Nothing at all, in both spellings, is no rows rather than a row.
        assert!(parse_completions(&Value::Null).0.is_empty());
        assert!(parse_completions(&json!({ "items": [] })).0.is_empty());
        // A row with no label is a row with nothing to show.
        assert!(parse_completions(&json!([{ "detail": "x" }])).0.is_empty());
    }

    /// Three shapes of `Hover.contents`, one markdown string out. Servers in
    /// the wild send all three, and the popup parses one thing.
    #[test]
    fn hover_contents_normalise_to_markdown() {
        let markup = json!({ "contents": { "kind": "markdown", "value": "# hi" } });
        assert_eq!(parse_hover(&markup).unwrap(), "# hi");

        let marked = json!({ "contents": { "language": "rust", "value": "fn f()" } });
        assert_eq!(parse_hover(&marked).unwrap(), "```rust\nfn f()\n```");

        let list = json!({ "contents": [
            { "language": "go", "value": "func F()" },
            "does a thing",
        ] });
        assert_eq!(
            parse_hover(&list).unwrap(),
            "```go\nfunc F()\n```\n\ndoes a thing"
        );

        // Nothing to say is not an empty popup.
        assert!(parse_hover(&json!({ "contents": "" })).is_none());
        assert!(parse_hover(&Value::Null).is_none());
    }

    /// Document highlights come back in file order, whatever order the server
    /// listed them in: what reads them draws the ones on screen, and it finds
    /// those by binary search.
    #[test]
    fn highlights_come_back_sorted_and_without_their_kind() {
        let result = json!([
            { "range": { "start": { "line": 9, "character": 4 },
                         "end": { "line": 9, "character": 9 } }, "kind": 2 },
            { "range": { "start": { "line": 1, "character": 3 },
                         "end": { "line": 1, "character": 8 } }, "kind": 1 },
        ]);
        let out = parse_ranges(&result);
        assert_eq!(
            out,
            [
                Span { line: 1, character: 3, end_line: 1, end_character: 8 },
                Span { line: 9, character: 4, end_line: 9, end_character: 9 },
            ]
        );

        // A server that answers with bare ranges is answering the same thing.
        let bare = json!([{ "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 2 } }]);
        assert_eq!(parse_ranges(&bare).len(), 1);

        // And nothing at all is no ranges rather than a panic.
        assert!(parse_ranges(&Value::Null).is_empty());
        assert!(parse_ranges(&json!([{ "kind": 1 }])).is_empty());
    }

    /// `Location`, `Location[]` and `LocationLink[]` are one list of places.
    /// A link's *selection* range is the name, which is what to jump to.
    #[test]
    fn locations_come_out_of_every_shape() {
        let one = json!({
            "uri": "file:///tmp/a.rs",
            "range": { "start": { "line": 4, "character": 8 }, "end": { "line": 4, "character": 9 } }
        });
        assert_eq!(
            parse_locations(&one),
            vec![Loc {
                path: PathBuf::from("/tmp/a.rs"),
                line: 4,
                character: 8
            }]
        );
        assert_eq!(parse_locations(&json!([one.clone(), one])).len(), 2);

        let link = json!([{
            "targetUri": "file:///tmp/b%20c.rs",
            "targetRange": { "start": { "line": 0, "character": 0 } },
            "targetSelectionRange": { "start": { "line": 7, "character": 2 } },
        }]);
        assert_eq!(
            parse_locations(&link),
            vec![Loc {
                path: PathBuf::from("/tmp/b c.rs"),
                line: 7,
                character: 2
            }]
        );

        assert!(parse_locations(&Value::Null).is_empty());
        assert!(parse_locations(&json!([])).is_empty());
    }

    /// A server that takes the splices and keeps the file, so that what it
    /// ends up holding can be compared with what the editor holds. Answers a
    /// hover with the text as it now has it.
    const ECHO_SERVER: &str = r#"
import sys, json
def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit(0)
        line = line.strip()
        if not line: break
        key, _, value = line.decode().partition(':')
        if key.strip().lower() == 'content-length': length = int(value.strip())
    return json.loads(sys.stdin.buffer.read(length))
def send(msg):
    body = json.dumps(msg).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
    sys.stdout.buffer.flush()
def offset(text, line, ch):
    lines = text.splitlines(True)
    return sum(len(l) for l in lines[:line]) + ch
text = ''
while True:
    msg = read()
    method, id = msg.get('method'), msg.get('id')
    params = msg.get('params') or {}
    if method == 'initialize':
        send({'jsonrpc': '2.0', 'id': id,
              'result': {'capabilities': {'textDocumentSync': 2, 'hoverProvider': True}}})
    elif method == 'textDocument/didOpen':
        text = params['textDocument']['text']
    elif method == 'textDocument/didChange':
        for change in params['contentChanges']:
            if 'range' in change:
                start = offset(text, change['range']['start']['line'], change['range']['start']['character'])
                end = offset(text, change['range']['end']['line'], change['range']['end']['character'])
                text = text[:start] + change['text'] + text[end:]
            else:
                # Whole-file sync, from a server that asked for splices. Said
                # out loud rather than accepted, or this test would pass on the
                # very fallback it exists to rule out.
                text = 'THE WHOLE FILE:\n' + change['text']
    elif method == 'textDocument/hover':
        send({'jsonrpc': '2.0', 'id': id,
              'result': {'contents': {'kind': 'markdown', 'value': text}}})
    elif method == 'shutdown':
        send({'jsonrpc': '2.0', 'id': id, 'result': None})
"#;

    /// The splices, all the way through: recorded by the document as the text
    /// is edited, translated by the worker, applied by a server that asked for
    /// them — and what it ends up holding is what the editor holds.
    ///
    /// This is the test for the thing that fails *quietly*. A desync between
    /// the two sides is not a crash; it is answers about a file that no longer
    /// exists anywhere, days later, and no other test would notice.
    #[test]
    fn a_server_that_takes_splices_ends_up_with_the_same_file() {
        use crate::state::document::{Document, Edit};
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join("text-editor-lsp-echo");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("echo-server.py");
        std::fs::write(&script, ECHO_SERVER).expect("write echo server");
        // Toml, because the other end-to-end test has Lua and the two run at
        // the same time in the same process.
        unsafe {
            std::env::set_var(
                "TEXTEDITOR_LSP_TOML",
                format!("python3 {}", script.display()),
            );
        }

        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        let path = dir.join("x.toml");
        let mut doc = Document::new(
            Some(path.clone()),
            Rope::from_str("one = 1\ntwo = 2\nthree = 3\n"),
        );
        doc.lsp_open = true;
        doc.lsp_synced = doc.version;
        handle.did_open(
            path.clone(),
            Language::Toml,
            None,
            doc.version,
            doc.text.clone(),
        );

        // A handful of splices of every shape: an insertion, a deletion, a
        // replacement, one on a later line, one that spans a line ending.
        let at = |doc: &Document, line: usize, col: usize| doc.text.line_to_char(line) + col;
        let edits = |doc: &Document| {
            vec![
                Edit { start: at(doc, 0, 6), removed: "1".into(), inserted: "111".into() },
                Edit { start: at(doc, 1, 0), removed: String::new(), inserted: "# a note\n".into() },
                Edit { start: at(doc, 3, 5), removed: " = 3".into(), inserted: String::new() },
            ]
        };
        for edit in edits(&doc) {
            doc.apply_edit(&edit);
        }
        // And a second batch, so the worker has to append two lots of splices
        // into one message the way a fast typist produces them.
        doc.apply_edit(&Edit {
            start: at(&doc, 0, 3),
            removed: "= 111".into(),
            inserted: "= 2".into(),
        });
        let changes = std::mem::take(&mut doc.lsp_changes);
        assert_eq!(changes.len(), 4, "one change per splice");
        handle.did_change(
            path.clone(),
            Language::Toml,
            None,
            doc.version,
            doc.text.clone(),
            Some(changes),
        );

        // The hover is answered with the file as the server has it, and the
        // query flushes the changes ahead of itself.
        handle.query(7, Ask::Hover, path, Language::Toml, None, 0, 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let reply = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "no reply from the server");
            match rx.recv_timeout(left) {
                Ok(Action::LspReply { request: 7, reply }) => break reply,
                Ok(_) => continue,
                Err(_) => panic!("no reply from the server"),
            }
        };
        match reply {
            LspReply::Hover(theirs) => assert_eq!(
                theirs.trim_end(),
                doc.text.to_string().trim_end(),
                "the server's file drifted from the editor's"
            ),
            other => panic!("expected the file back, got {other:?}"),
        }
        handle.shutdown();
    }

    /// Enough of a server to answer one question, spoken over real pipes.
    const FAKE_SERVER: &str = r#"
import sys, json
def read():
    length = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit(0)
        line = line.strip()
        if not line: break
        key, _, value = line.decode().partition(':')
        if key.strip().lower() == 'content-length': length = int(value.strip())
    return json.loads(sys.stdin.buffer.read(length))
def send(msg):
    body = json.dumps(msg).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
    sys.stdout.buffer.flush()
while True:
    msg = read()
    method, id = msg.get('method'), msg.get('id')
    if method == 'initialize':
        send({'jsonrpc': '2.0', 'id': id, 'result': {'capabilities': {}}})
    elif method == 'textDocument/hover':
        send({'jsonrpc': '2.0', 'id': id,
              'result': {'contents': {'kind': 'markdown', 'value': '```lua\nfunction f()\n```'}}})
    elif method == 'shutdown':
        send({'jsonrpc': '2.0', 'id': id, 'result': None})
"#;

    /// The whole round trip over a real subprocess: framing out, the request
    /// held until `initialized`, the response matched back to the id we chose,
    /// and the answer arriving as an `Action`. Skipped where there is no
    /// python3 to play the server — it is the stand-in, not the thing tested.
    #[test]
    fn a_query_round_trips_through_a_real_subprocess() {
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let dir = std::env::temp_dir().join("text-editor-lsp-test");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("fake-server.py");
        std::fs::write(&script, FAKE_SERVER).expect("write fake server");
        // Lua, because nothing else in the tests goes near it.
        unsafe {
            std::env::set_var(
                "TEXTEDITOR_LSP_LUA",
                format!("python3 {}", script.display()),
            );
        }

        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        let path = dir.join("x.lua");
        handle.did_open(
            path.clone(),
            Language::Lua,
            None,
            1,
            Rope::from_str("function f() end\n"),
        );
        handle.query(42, Ask::Hover, path, Language::Lua, None, 0, 9);

        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let hover = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "no reply from the server");
            match rx.recv_timeout(left) {
                Ok(Action::LspReply { request, reply }) => {
                    assert_eq!(request, 42, "a reply carries the id that asked");
                    break reply;
                }
                Ok(_) => continue,
                Err(_) => panic!("no reply from the server"),
            }
        };
        match hover {
            LspReply::Hover(markdown) => assert!(markdown.contains("function f()"), "{markdown}"),
            other => panic!("expected hover, got {other:?}"),
        }
        handle.shutdown();
    }

    /// Installing a server must land in the editor's own folder and nowhere
    /// else — no root, no system prefix, no fighting with what a project put
    /// on `PATH` — and what we installed there has to be what then runs.
    #[test]
    fn installs_stay_inside_the_editors_own_folder() {
        let root = std::env::temp_dir().join("text-editor-servers-test");
        let _ = std::fs::create_dir_all(root.join("bin"));
        unsafe {
            std::env::set_var("TEXTEDITOR_SERVERS_DIR", &root);
        }
        let root_text = root.to_string_lossy().into_owned();

        for language in Language::ALL {
            let Some(plan) = install_plan(*language) else {
                continue;
            };
            assert_eq!(plan.root, root);
            // rustup is the one documented exception: a toolchain component
            // belongs to the toolchain, and rustup is already per-user.
            if plan.steps.iter().any(|s| s.argv[0] == "rustup") {
                continue;
            }
            for step in &plan.steps {
                let mentions = step
                    .argv
                    .iter()
                    .chain(step.env.iter().map(|(_, value)| value))
                    .any(|word| word.contains(&root_text));
                assert!(
                    mentions,
                    "{}: `{}` does not write into {root_text}",
                    language.name(),
                    step.argv.join(" ")
                );
                // And no placeholder survives into something we would run.
                assert!(!step.argv.iter().any(|a| a.contains('{')));
            }
        }

        // A server sitting in our own bin directory is the one that runs, not
        // whatever a bare name would have found on PATH.
        let ours = root.join("bin").join("pretend-language-server");
        std::fs::write(&ours, "#!/bin/sh\n").expect("write");
        assert_eq!(resolve("pretend-language-server"), ours.to_string_lossy());
        // Anything we did not install falls through to PATH, untouched.
        assert_eq!(resolve("definitely-not-installed"), "definitely-not-installed");
        unsafe {
            std::env::remove_var("TEXTEDITOR_SERVERS_DIR");
        }
    }

    /// A path with a space, a hash or an accent has to survive the trip to a
    /// URI and back, or a jump lands nowhere.
    #[test]
    fn uris_round_trip() {
        for path in ["/tmp/a b.rs", "/tmp/#weird/ünïcode.rs", "/tmp/plain.rs"] {
            let uri = file_uri(Path::new(path));
            assert_eq!(uri_to_path(&uri), Some(PathBuf::from(path)), "{uri}");
        }
    }
}

fn encode_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 8);
    // Windows paths need a leading slash: file:///C:/…
    if !raw.starts_with('/') {
        out.push('/');
    }
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            b'\\' => out.push('/'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn file_uri(path: &Path) -> String {
    format!("file://{}", encode_path(path))
}

fn dir_uri(path: &Path) -> String {
    file_uri(path)
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    // file:///C:/… on Windows.
    #[cfg(windows)]
    let decoded = decoded.trim_start_matches('/').to_string();
    Some(PathBuf::from(decoded))
}
