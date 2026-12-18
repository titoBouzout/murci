//! Language-server client.
//!
//! One subprocess per language, supervised on its own thread. Adding a server
//! is data (`SERVERS`), not code. Everything the UI thread does here is a
//! channel push; everything that comes back is an `Action`. A server that is
//! missing, slow, or wedged degrades the diagnostics layer and nothing else.

use std::collections::{BTreeMap, HashMap};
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
/// `MURCI_LSP_*` go by, and neither of those is about comments.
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
/// `MURCI_LSP_RUST="/path/to/rust-analyzer --flag"`, which replaces the
/// list outright; an empty value disables the server for that language.
pub fn specs_for(language: Language) -> Vec<ServerSpec> {
    let key = format!("MURCI_LSP_{}", language.lsp_id().to_uppercase());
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

/// Which *server* a language is served by: the argv we would start for it.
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
pub fn server_id(language: Language) -> Option<String> {
    let spec = spec_for(language)?;
    let mut id = spec.command;
    for arg in spec.args {
        id.push(' ');
        id.push_str(&arg);
    }
    Some(id)
}

/// Every language this server answers for — who a status is about, and whose
/// files have to be announced again when it dies.
fn languages_of(id: &str) -> Vec<Language> {
    Language::ALL
        .iter()
        .copied()
        .filter(|language| server_id(*language).as_deref() == Some(id))
        .collect()
}

/// What to call it in a sentence: the command, without the arguments that make
/// the id unique.
fn label_of(id: &str) -> &str {
    id.split_whitespace().next().unwrap_or(id)
}

/// Say the same thing about every language this server answers for. A status
/// is about the server, and there is one of those per project, not per
/// language.
fn announce(actions: &Sender<Action>, id: &str, status: LspStatus) {
    for language in languages_of(id) {
        let _ = actions.send(Action::LspStatusChanged {
            language,
            status: status.clone(),
        });
    }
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

/// A question put to a server: one request/response round trip.
///
/// Most of these are about one character and answer with markup or with
/// locations, which is why the vocabulary started out closed around a
/// `TextDocumentPositionParams`. The ones that came later need something more
/// than the position — a new name, a run of text, how the file is indented —
/// and they carry it in a [`Detail`] beside the kind rather than inside it:
/// this enum is `Copy`, is the key of every map a question passes through, and
/// is compared to decide which question supersedes which, none of which
/// survives a `String` in one of the variants.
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
    /// What the *project* declares under a name (`workspace/symbol`). The
    /// other question here that is not about a position — it is about a word,
    /// which is why it carries one in its [`Detail`] — and the only one asked
    /// about something the user never pointed at: a type written inside an
    /// answer, which is text this editor composed and has no file behind it.
    /// A query matches loosely, so the answer comes back with the names the
    /// server matched and the caller keeps the one it asked for.
    Named,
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
    /// The call the caret is standing inside and which of its arguments it is
    /// at (`textDocument/signatureHelp`). Asked while typing like `Complete`,
    /// and for the same reason: what is worth knowing is what goes in the gap
    /// you are typing into, and after the closing bracket it is too late.
    Signature,
    /// What there is to rename at this position (`textDocument/prepareRename`)
    /// — the run of text that *is* the name, and what it reads now. Asked
    /// before the field opens so that the field opens on the right word: the
    /// caret inside `foo.bar` is renaming one of the two, and only the server
    /// knows which.
    Naming,
    /// Rename it (`textDocument/rename`). The one question whose answer is not
    /// something to read: it is a set of edits, across as many files as the
    /// name is used in, which is why it is the only one that can change a file
    /// nobody has open.
    Rename,
    /// What can be done about the text here (`textDocument/codeAction`): the
    /// fix for the squiggle under the caret, the import that is missing, the
    /// refactor for what is selected. Answered with a list of offers, each of
    /// which is *run* rather than read — see [`LspMessage::Invoke`].
    Actions,
    /// Lay this file out again, as the language's own formatter would
    /// (`textDocument/formatting`, or `rangeFormatting` when the question is
    /// about a selection — the [`Detail`] says which).
    Format,
    /// A command the server offered, run (`workspace/executeCommand`). Never
    /// asked for by name: it is the second half of a code action that carries
    /// a command instead of an edit, and it is here because the round trip has
    /// to be waited on like any other or a command that failed would fail
    /// silently.
    Execute,
}

/// What a question needs beyond the character it is asked at.
///
/// Three of the questions need something more, and it lives here rather than
/// in [`Ask`] for the reason that type's comment gives. Everything else
/// answers `None`, which is most of them: a position is the whole question.
///
/// A command the server offered is not here, and deliberately: running one
/// means handing the offer back exactly as it arrived, which is a thing the
/// worker keeps rather than a thing that travels — see [`LspMessage::Invoke`].
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Detail {
    #[default]
    None,
    /// A name: what a rename renames to, and what a `workspace/symbol` query
    /// is looking for.
    Name(String),
    /// The run a code action is offered for: what is selected, or the line the
    /// caret is on when nothing is.
    Run(Span),
    /// How this file is indented, for the formatter being told to lay it out
    /// again — and the run to lay out, when it is not the whole file.
    Layout {
        width: usize,
        spaces: bool,
        run: Option<Span>,
    },
}

impl Ask {
    pub fn method(self, detail: &Detail) -> &'static str {
        match self {
            Ask::Hover => "textDocument/hover",
            Ask::Definition => "textDocument/definition",
            Ask::TypeDefinition => "textDocument/typeDefinition",
            Ask::Implementation => "textDocument/implementation",
            Ask::Declaration => "textDocument/declaration",
            Ask::References => "textDocument/references",
            Ask::Symbols => "textDocument/documentSymbol",
            Ask::Named => "workspace/symbol",
            Ask::Occurrences => "textDocument/documentHighlight",
            Ask::Complete => "textDocument/completion",
            Ask::Signature => "textDocument/signatureHelp",
            Ask::Naming => "textDocument/prepareRename",
            Ask::Rename => "textDocument/rename",
            Ask::Actions => "textDocument/codeAction",
            // The one question with two methods, and the run is what picks:
            // the whole file, or the lines that are selected. A server may
            // answer one and not the other, which is why the capability check
            // reads the detail too.
            Ask::Format => match detail {
                Detail::Layout { run: Some(_), .. } => "textDocument/rangeFormatting",
                _ => "textDocument/formatting",
            },
            Ask::Execute => "workspace/executeCommand",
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
            Ask::Named => "symbol",
            Ask::Occurrences => "occurrences",
            Ask::Complete => "completions",
            Ask::Signature => "signature",
            // Both halves of a rename say "rename": the first is the question
            // nobody asked out loud, and a failure in it is a rename that did
            // not happen as far as the user is concerned.
            Ask::Naming | Ask::Rename => "rename",
            Ask::Actions => "code actions",
            Ask::Format => "formatting",
            Ask::Execute => "command",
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

/// One thing a `WorkspaceEdit` asks for.
///
/// A rename is the reason this exists: what comes back from one is not text
/// for the file that was asked about, it is a list of changes to every file the
/// name appears in — and, for a language where a module *is* a file, the file
/// itself moving. Both shapes of the protocol's answer (`changes`, keyed by
/// uri, and `documentChanges`, which is ordered and can move files) collapse
/// to this list, in the order the server gave them.
#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    /// Runs of text in one file, and what goes in each. LSP-native
    /// coordinates, like everything else here: the document is what turns a
    /// line and a UTF-16 column into an offset, and the document is not here —
    /// and for a file nobody has open there is no document at all.
    Edit { path: PathBuf, edits: Vec<(Span, String)> },
    /// A file to move. `rust-analyzer` answers a rename of a module with one
    /// of these, and a rename that changed every mention of the name but left
    /// the file called what it was is a rename that half happened.
    Moved { from: PathBuf, to: PathBuf },
    /// A file to create, or one to delete. Carried rather than dropped so the
    /// editor can *say* what it is not doing: it never creates or deletes the
    /// user's files because a server asked it to, and an answer that quietly
    /// lost half of itself is worse than one that says which half.
    Create(PathBuf),
    Delete(PathBuf),
}

/// One thing that could be done about the text here, as `textDocument/
/// codeAction` offers it.
///
/// What it *does* is not here: it is an edit, or a command, or both, and all
/// three are the server's own JSON, which the client hands back untouched
/// rather than understanding. The worker keeps the answer it sent and the row
/// is picked by its number — see [`LspMessage::Invoke`] — so nothing about the
/// protocol has to travel through the state to be given back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeAction {
    pub title: String,
    /// `quickfix`, `refactor.extract`, `source.organizeImports`… empty when
    /// the server did not say. Drawn dim beside the title, because a list of
    /// six fixes and one import reads by its kinds.
    pub kind: String,
    /// The server's own pick: the fix it would apply if it had to choose one.
    pub preferred: bool,
    /// The row is an offer the server has already said it cannot honour here,
    /// and this is its reason. Shown and not run.
    pub disabled: Option<String>,
}

/// The call the caret is inside, as `textDocument/signatureHelp` reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signature {
    /// The whole signature as the server wrote it, in one line.
    pub label: String,
    /// The argument the caret is at, as a run of `label` counted in chars.
    /// `None` when the server named none, or named one that is not in the
    /// label — in which case the signature is still worth showing.
    pub active: Option<(usize, usize)>,
    /// What the server says about that argument, or about the signature when
    /// it says nothing about the argument. Markdown, like a hover.
    pub doc: String,
    /// Which of the overloads this is, and how many there are: `2 of 5` is the
    /// difference between a signature that looks wrong and one that is the
    /// second of five.
    pub index: usize,
    pub count: usize,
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
    /// What the project declares under a name, in the order the server ranked
    /// it: the name as the server spells it, and where it is. Two things
    /// rather than a [`Loc`], because a `workspace/symbol` query matches
    /// loosely — `Element` answers for `DOMElement` too — and the caller is
    /// looking for the word it asked about, not the server's best guess.
    Named(Vec<(String, Loc)>),
    /// What a file declares, in the order the server listed it — which is the
    /// order they appear in the file for every server worth using.
    Symbols(Vec<Symbol>),
    /// What could be typed here, in the order the server listed it, and
    /// whether it said the list is partial (`isIncomplete`) — which is the
    /// server saying "ask me again when they type more", and the only thing
    /// that makes a keystroke cost a round trip once a list is up.
    Completions { items: Vec<Completion>, incomplete: bool },
    /// A `WorkspaceEdit`: what to change, where, in the order the server said
    /// it. What a rename answers, and what a code action carrying an edit
    /// comes to.
    Edits(Vec<Fix>),
    /// What could be done about the text here, in the order the server offered
    /// it. A row is run by its number in this list — see
    /// [`LspMessage::Invoke`].
    Actions(Vec<CodeAction>),
    /// The call the caret is inside and which argument it is at.
    Signature(Signature),
    /// The run `prepareRename` says is the name here, and what it reads now:
    /// where the field goes and what it opens on.
    Naming { span: Span, placeholder: String },
    /// It was done, and there is nothing to show for it — a command the server
    /// ran on its own side. Not `Empty`, which is "asked and answered with
    /// nothing" and reads as a failure.
    Done,
    /// The server answered, and the answer was nothing.
    Empty,
    Failed(String),
}

/// The project a file belongs to — the root that holds it, or `None`
/// for a file that is under no root at all.
pub type Root = Option<PathBuf>;

/// Which server a file talks to: the argv and the project, and neither alone.
///
/// Not the project alone, because two languages in one folder are two servers.
/// Not the language, because one server answers for several of them
/// ([`server_id`]) — and keying by the language started one process per
/// language, each of which had never been told about the other's files.
/// And not the argv alone, because two windows on two projects want two
/// servers of the same kind, each rooted where its own project is, or the
/// second project's imports resolve against the first one's.
///
/// The key travels with every message, and a document's is decided once — when
/// it is announced — so the file that was opened keeps talking to the server it
/// was opened on.
type Key = (ServerId, Root);

/// Which server, as [`server_id`] spells it — the argv, not the language.
type ServerId = String;

/// The server a file of this language in this project talks to, or `None` when
/// no server is known for the language at all.
fn key_of(language: Language, root: Root) -> Option<Key> {
    Some((server_id(language)?, root))
}

pub enum LspMessage {
    /// Every root still worth a server, declared rather than diffed: the
    /// worker kills the servers whose root is not in the list. Sent whenever
    /// the folders a window shows change, a window closes, or a document
    /// moves — the same shape as the filesystem worker's watches, and for the
    /// same reason.
    ///
    /// `on_show` is the subset of them the user actually put on a sidebar,
    /// which is the only thing a server is ever given as a working directory:
    /// a root worked out from a loose file's own folder is a guess at where to
    /// look for a manifest, and never somewhere to *run* things. See
    /// [`working_dir`].
    Roots { roots: Vec<Root>, on_show: Vec<PathBuf> },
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
        /// What this kind of question needs beyond the position. `None` for
        /// most of them.
        detail: Detail,
    },
    /// Run one of the code actions a server offered, by its number in the
    /// answer it came in.
    ///
    /// By number, and not by handing the offer back, because what an offer
    /// *is* is the server's own JSON — an edit, a command, a blob of `data`
    /// only it understands — and the way to run it right is to give it back
    /// exactly as it arrived. So the worker keeps the answer it sent, the
    /// state keeps a list of titles, and this says which one. `answer` is the
    /// request the list came from: a list picked from after a newer one has
    /// arrived is a list whose numbers mean something else, and it is dropped
    /// rather than run.
    Invoke {
        request: u64,
        answer: u64,
        index: usize,
        path: PathBuf,
        language: Language,
        root: Root,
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
    /// worker's: how long to wait for an answer, and everything `lsp.json`
    /// says about the servers themselves — the arguments they are started
    /// with, what they are told at startup, and the settings they ask for
    /// while running.
    ///
    /// A server already running is not restarted for a change here: what it
    /// was started with, it was started with. What it *pulls*
    /// (`workspace/configuration`) is answered from whatever is current, so
    /// that half reaches it at once.
    Settings {
        answer_timeout_ms: u64,
        servers: Arc<BTreeMap<String, crate::user::lsp::Server>>,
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
    /// The code actions a server just offered, exactly as it wrote them, on
    /// their way to being kept until one of them is picked. See
    /// [`Server::offered`].
    Offered(Key, u64, Vec<Value>),
    /// The complaints a server published about one file, exactly as it wrote
    /// them, on their way to being kept for the next code action. The parsed
    /// ones go straight to the state from the reader; these are the copy a
    /// `codeAction` request has to be able to hand back — see
    /// [`Server::diagnostics`].
    Published(Key, PathBuf, Vec<Value>),
    /// The server is asking what it has been configured with
    /// (`workspace/configuration`), and which sections it wants.
    ///
    /// Forwarded from the reader rather than answered there so that there is
    /// one copy of what the user said: the settings live with the supervisor
    /// and change while a server is running, and a reader answering from a
    /// snapshot taken when it started would tell a server something that
    /// stopped being true. `id` is the protocol's, handed back untouched.
    Configure(Key, Value, Vec<Option<String>>),
}

#[derive(Clone)]
pub struct LspHandle {
    tx: Sender<LspMessage>,
}

impl LspHandle {
    /// The roots still in use — every folder a window is showing, and the root
    /// of every document that is open. Servers rooted anywhere else are shut
    /// down. `on_show` is which of them are folders on a sidebar.
    pub fn roots(&self, roots: Vec<Root>, on_show: Vec<PathBuf>) {
        let _ = self.tx.send(LspMessage::Roots { roots, on_show });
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
    pub fn settings(
        &self,
        answer_timeout_ms: u64,
        servers: Arc<BTreeMap<String, crate::user::lsp::Server>>,
    ) {
        let _ = self.tx.send(LspMessage::Settings {
            answer_timeout_ms,
            servers,
        });
    }
    pub fn did_save(&self, path: PathBuf, language: Language, root: Root) {
        let _ = self.tx.send(LspMessage::DidSave { path, language, root });
    }
    pub fn did_close(&self, path: PathBuf, language: Language, root: Root) {
        let _ = self.tx.send(LspMessage::DidClose { path, language, root });
    }
    #[allow(clippy::too_many_arguments)]
    pub fn query(
        &self,
        request: u64,
        kind: Ask,
        path: PathBuf,
        language: Language,
        root: Root,
        line: usize,
        character: usize,
        detail: Detail,
    ) {
        let _ = self.tx.send(LspMessage::Query {
            request,
            kind,
            path,
            language,
            root,
            line,
            character,
            detail,
        });
    }
    /// Run the code action at `index` of the answer to `answer`.
    pub fn invoke(
        &self,
        request: u64,
        answer: u64,
        index: usize,
        path: PathBuf,
        language: Language,
        root: Root,
    ) {
        let _ = self.tx.send(LspMessage::Invoke {
            request,
            answer,
            index,
            path,
            language,
            root,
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
///
/// Ours, the kind, and the file it was about. The file is only read by one
/// answer — a formatter's, which is a list of edits with nothing in it saying
/// what they are edits *to* — but it is put here for all of them rather than
/// carried alongside, because a second map keyed by the same id is a second
/// map to keep in step.
type Pending = Arc<Mutex<HashMap<i64, (u64, Ask, PathBuf)>>>;

struct Server {
    child: Child,
    writer: Writer,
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
    queued_queries: Vec<(i64, Ask, Detail, Value)>,
    open: HashMap<PathBuf, u64>,
    /// The files in `open` that *we* opened to answer a question, oldest
    /// first, rather than because somebody is looking at them.
    ///
    /// A server answers about the files it has been told about and about no
    /// others: ask `typescript-language-server` what a type in `lib.dom.d.ts`
    /// is, and if nobody has that file open it answers null — which is
    /// indistinguishable from "there is nothing there", and is silent because
    /// it is the pointer that asked. So a question about a file the server has
    /// never heard of announces it first (`borrow`).
    ///
    /// Bounded, and closed again oldest-first: a session's worth of
    /// declarations followed one after another must not end with a hundred
    /// files held open in a server on this editor's behalf.
    borrowed: std::collections::VecDeque<PathBuf>,
    pending: Pending,
    /// What the server said it can do, from its `initialize` reply. Empty
    /// until then, which is why nothing that reads it happens before.
    caps: Value,
    /// Whether it takes a `didChange` as the splices or only as the whole
    /// file, which is the `textDocumentSync` it declared.
    incremental: bool,
    /// The last complaints it published about each open file, exactly as it
    /// wrote them.
    ///
    /// Kept as the server's own JSON because that is what a code action wants
    /// to be asked about: the protocol says the `context.diagnostics` of a
    /// `codeAction` request are the diagnostics the server itself published,
    /// and several servers carry a `data` blob in one that only they can read
    /// — parse it into our own shape and hand back a reconstruction and the
    /// fix it offers is a fix for something else. Bounded by the files that
    /// are open, and dropped with each of them.
    diagnostics: HashMap<PathBuf, Vec<Value>>,
    /// The last list of code actions this server offered, and the request it
    /// answered. Kept for the same reason the diagnostics are: what runs an
    /// offer is the offer itself, given back exactly as it arrived.
    ///
    /// One list, not a list per request: a person is looking at one list of
    /// offers, and the numbers in an older one mean something else.
    offered: Option<(u64, Vec<Value>)>,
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
/// three inside ten minutes is a server that cannot survive what we hand it.
/// Minutes, not seconds: a type-checker running out of memory takes that long
/// to fill it, and a shorter window restarted it into the same wall forever.
const CRASH_WINDOW: Duration = Duration::from_secs(10 * 60);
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
#[derive(Clone)]
struct Tuning {
    /// How long a question may go unanswered. `None` when the user turned the
    /// waiting off, and then nothing is ever given up on.
    timeout: Option<Duration>,
    /// What the user said about each server, by the name it is started under.
    /// Empty until the settings arrive, which is before any server does: the
    /// first thing the state does with `lsp.json` is send it here.
    servers: Arc<BTreeMap<String, crate::user::lsp::Server>>,
}

impl Default for Tuning {
    /// What holds between the worker starting and the settings arriving,
    /// which is a moment: nothing said about any server, and the same wait
    /// `lsp.json` ships with, so a question asked in that moment cannot hang
    /// forever.
    fn default() -> Tuning {
        Tuning {
            timeout: Some(Duration::from_secs(30)),
            servers: Arc::new(BTreeMap::new()),
        }
    }
}

impl Tuning {
    /// What was said about the server started as `command`, if anything.
    ///
    /// By the name in the registry — `rust-analyzer`, `pylsp` — which is what
    /// a person writing the file knows it as, and not the absolute path it may
    /// have resolved to on this machine.
    fn of(&self, command: &str) -> Option<&crate::user::lsp::Server> {
        self.servers.get(command)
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
    // The roots that are folders on a sidebar, from the last `Roots`. Only
    // these are ever a server's working directory — see [`working_dir`]. Empty
    // until the first one arrives, which errs the safe way: a server started
    // before the state has said anything runs in a folder of ours.
    let mut on_show: Vec<PathBuf> = Vec::new();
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

                    LspMessage::Roots { roots, on_show: shown } => {
                        // Kept for as long as the worker runs: a server is
                        // started lazily, long after the roots were declared,
                        // and this is what says whether its root is a folder
                        // somebody is looking at.
                        on_show = shown;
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
                                for language in languages_of(&key.0) {
                                    let _ = actions.send(Action::LspServerLost {
                                        language,
                                        root: key.1.clone(),
                                        reopen: true,
                                    });
                                }
                            }
                        }
                    }

                    LspMessage::DidOpen { path, language, root, version, text } => {
                        // Whatever was in hand for this file described the
                        // conversation before this one: the server is about to
                        // be given the text itself.
                        pending.remove(&path);
                        let Some(server) = ensure(&mut servers, language, root, &on_show, &self_tx, &actions, &tuning) else { continue };
                        // If we were holding it open to answer a question, give
                        // it back first: what follows is the same file with a
                        // rope behind it, and two `didOpen`s for one file is a
                        // thing no server is promised.
                        give_back(server, &path);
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
                        let Some(key) = key_of(language, root) else { continue };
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
                                let id = map.iter().find(|(_, (r, ..))| *r == request).map(|(id, _)| *id)?;
                                map.remove(&id);
                                Some(id)
                            });
                            if let Some(id) = found {
                                server.waiting.retain(|(_, waiting)| *waiting != id);
                                // Still held for a server that is starting: it never
                                // goes, so there is nothing to call off there.
                                let held = server.queued_queries.len();
                                server.queued_queries.retain(|(queued, ..)| *queued != id);
                                if server.queued_queries.len() < held {
                                    break;
                                }
                                let _ = server.writer.send(json!({
                                    "jsonrpc": "2.0",
                                    "method": "$/cancelRequest",
                                    "params": { "id": id },
                                }));
                                break;
                            }
                        }
                    }

                    LspMessage::Settings { answer_timeout_ms, servers: configured } => {
                        tuning = Tuning {
                            timeout: (answer_timeout_ms > 0)
                                .then(|| Duration::from_millis(answer_timeout_ms)),
                            servers: configured,
                        };
                        // The servers already running hear the half of it that
                        // can reach them: what they were *started* with is
                        // what they were started with, but what they were told
                        // about their settings is a notification they take at
                        // any time. Told rather than made to ask — a server
                        // that pulls instead will pull, and gets the same
                        // answer from the same place.
                        for server in servers.values_mut() {
                            let settings = tuning
                                .of(&server.command)
                                .map(|s| s.settings.clone())
                                .unwrap_or(Value::Null);
                            if settings.is_null() {
                                continue;
                            }
                            send_notification(
                                server,
                                "workspace/didChangeConfiguration",
                                json!({ "settings": settings }),
                            );
                        }
                    }

                    LspMessage::Query { request, kind, path, language, root, line, character, detail } => {
                        // Whatever is queued for this file goes first: an
                        // answer about text the server has not been told about
                        // yet is an answer about the wrong file.
                        flush_one(&mut servers, &mut pending, &path);
                        let Some(server) = ensure(&mut servers, language, root, &on_show, &self_tx, &actions, &tuning) else {
                            let _ = actions.send(Action::LspReply {
                                request,
                                reply: LspReply::Failed(format!("no server for {}", language.name())),
                            });
                            continue;
                        };
                        // A question about a file it has never been told about
                        // is a question about nothing, and the nothing comes
                        // back as an empty answer: this is where a declaration
                        // in a `.d.ts` nobody has open stops being unanswerable.
                        // `workspace/symbol` is the exception — it names a file
                        // only to say which server to ask.
                        if kind != Ask::Named && !server.open.contains_key(&path) {
                            borrow(server, &path);
                        }
                        // A question it said it does not answer is a round trip
                        // to be told so. Only once it has said — before that
                        // the question waits with the rest.
                        if server.initialized && !provides(&server.caps, kind, &detail) {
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
                            map.insert(id, (request, kind, path.clone()));
                        }
                        let complaints = server.diagnostics.get(&path).cloned().unwrap_or_default();
                        let params = query_params(&path, kind, line, character, &detail, complaints);
                        let msg = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "method": kind.method(&detail),
                            "params": params,
                        });
                        if server.initialized {
                            if let Some(timeout) = tuning.timeout {
                                server.waiting.push_back((Instant::now() + timeout, id));
                            }
                            let _ = server.writer.send(msg);
                        } else {
                            server.queued_queries.push((id, kind, detail, msg));
                        }
                    }

                    // One of the offers this server made, given back to it.
                    //
                    // An offer carries an edit, or a command, or both — and
                    // when it carries both the protocol is explicit about the
                    // order: the edit first, then the command. So the edit
                    // goes back as this question's answer and the command
                    // becomes a question of its own, which is the only reason
                    // one message can turn into two.
                    LspMessage::Invoke { request, answer, index, path, language, root } => {
                        let reply = |reply| {
                            let _ = actions.send(Action::LspReply { request, reply });
                        };
                        // Whatever is queued for this file goes first, for the
                        // reason a query does it: a command run against text
                        // the server has not been told about is a command run
                        // against the wrong file.
                        flush_one(&mut servers, &mut pending, &path);
                        let server = key_of(language, root).and_then(|key| servers.get_mut(&key));
                        let Some(server) = server else {
                            reply(LspReply::Failed(format!("no server for {}", language.name())));
                            continue;
                        };
                        // The list this number counts into is the one that is
                        // still on screen, or the number means something else.
                        let item = match &server.offered {
                            Some((from, items)) if *from == answer => items.get(index).cloned(),
                            _ => None,
                        };
                        let Some(item) = item else {
                            reply(LspReply::Failed("that offer is no longer on the table".into()));
                            continue;
                        };
                        let edit = item.get("edit").map(parse_workspace_edit).unwrap_or_default();
                        if !edit.is_empty() {
                            reply(LspReply::Edits(edit));
                        }
                        // A command is the server doing it on its own side,
                        // and what comes back from one is nothing: the changes
                        // it makes arrive as a `workspace/applyEdit` of its
                        // own, which is a request to us and is answered where
                        // the rest of them are.
                        let Some(command) = item.get("command") else {
                            if item.get("edit").is_none() {
                                reply(LspReply::Failed("that offer does nothing".into()));
                            }
                            continue;
                        };
                        // A `Command` may itself be the whole item — some
                        // servers answer `codeAction` with bare commands — in
                        // which case its `command` field is the name.
                        let command = match command.get("command") {
                            Some(_) => command.clone(),
                            None => item.clone(),
                        };
                        let id = server.next_id;
                        server.next_id += 1;
                        if let Ok(mut map) = server.pending.lock() {
                            map.insert(id, (request, Ask::Execute, path.clone()));
                        }
                        let msg = json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "method": "workspace/executeCommand",
                            "params": {
                                "command": command.get("command").cloned().unwrap_or(Value::Null),
                                "arguments": command.get("arguments").cloned().unwrap_or(json!([])),
                            },
                        });
                        if server.initialized {
                            if let Some(timeout) = tuning.timeout {
                                server.waiting.push_back((Instant::now() + timeout, id));
                            }
                            let _ = server.writer.send(msg);
                        } else {
                            server.queued_queries.push((id, Ask::Execute, Detail::None, msg));
                        }
                    }

                    LspMessage::DidSave { path, language, root } => {
                        flush_one(&mut servers, &mut pending, &path);
                        if let Some(server) = key_of(language, root).and_then(|key| servers.get_mut(&key)) {
                            send_notification(server, "textDocument/didSave", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::DidClose { path, language, root } => {
                        pending.remove(&path);
                        if let Some(server) = key_of(language, root).and_then(|key| servers.get_mut(&key)) {
                            server.open.remove(&path);
                            server.held.remove(&path);
                            server.diagnostics.remove(&path);
                            send_notification(server, "textDocument/didClose", json!({
                                "textDocument": { "uri": file_uri(&path) }
                            }));
                        }
                    }

                    LspMessage::Internal(Internal::Initialized(key, caps)) => {
                        // Every language this one answers for: the trigger
                        // characters and the status below are the server's, and
                        // the editor files both of them per language.
                        let languages = languages_of(&key.0);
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
                            for language in &languages {
                                let _ = actions.send(Action::LspTriggers {
                                    language: *language,
                                    chars: triggers.clone(),
                                });
                            }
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
                            // What `lsp.json` says this one is to be
                            // configured with, pushed at it now that it is
                            // listening. Servers are split about half and half
                            // on whether they take this or pull it, and the
                            // ones that pull get the same answer from the same
                            // place — so saying it is never wrong, and not
                            // saying it leaves the pushers on their defaults.
                            let settings = tuning
                                .of(&server.command)
                                .map(|s| s.settings.clone())
                                .unwrap_or(Value::Null);
                            if !settings.is_null() {
                                let _ = server.writer.send(json!({
                                    "jsonrpc": "2.0",
                                    "method": "workspace/didChangeConfiguration",
                                    "params": { "settings": settings },
                                }));
                            }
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
                            for (id, kind, detail, msg) in std::mem::take(&mut server.queued_queries) {
                                if provides(&server.caps, kind, &detail) {
                                    if let Some(timeout) = tuning.timeout {
                                        server.waiting.push_back((Instant::now() + timeout, id));
                                    }
                                    let _ = server.writer.send(msg);
                                    continue;
                                }
                                let asked = server.pending.lock().ok().and_then(|mut m| m.remove(&id));
                                if let Some((request, kind, _)) = asked {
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
                            announce(&actions, &key.0, LspStatus::Running(server.command.clone()));
                        }
                    }

                    LspMessage::Internal(Internal::Working(key, what)) => {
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
                        let status = match what {
                            Some(what) => LspStatus::Working(what),
                            None => LspStatus::Running(server.command.clone()),
                        };
                        announce(&actions, &key.0, status);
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

                    // The complaints as the server wrote them, kept for the
                    // code action that will be asked about them. Only for a
                    // file it still has open: a publish that crosses a close
                    // would otherwise leave a file's worth of JSON behind
                    // nothing ever asks about again.
                    LspMessage::Internal(Internal::Offered(key, request, items)) => {
                        if let Some(server) = servers.get_mut(&key) {
                            server.offered = Some((request, items));
                        }
                    }

                    LspMessage::Internal(Internal::Published(key, path, items)) => {
                        if let Some(server) =
                            servers.get_mut(&key).filter(|s| s.open.contains_key(&path))
                        {
                            server.diagnostics.insert(path, items);
                        }
                    }

                    LspMessage::Internal(Internal::Configure(key, id, sections)) => {
                        let Some(server) = servers.get(&key) else { continue };
                        let settings = tuning.of(&server.command).map(|s| &s.settings);
                        let answer: Vec<Value> = sections
                            .iter()
                            .map(|section| match (settings, section) {
                                (Some(settings), Some(section)) => section_of(settings, section),
                                // No section asked for is the whole of what we
                                // were told; nothing configured is the honest
                                // null, which every server reads as "use your
                                // own defaults".
                                (Some(settings), None) => settings.clone(),
                                (None, _) => Value::Null,
                            })
                            .collect();
                        let _ = server.writer.send(json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": Value::Array(answer),
                        }));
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
                        announce(&actions, &key.0, LspStatus::Failed(why));
                        for language in languages_of(&key.0) {
                            let _ = actions.send(Action::LspServerLost {
                                language,
                                root: key.1.clone(),
                                reopen: had_files && strikes <= MAX_CRASHES,
                            });
                        }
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
                        let Some((request, kind, _)) = server.pending.lock().ok().and_then(|mut m| m.remove(&id))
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
    if let Some(batch) = pending.remove(path)
        && let Some(server) = servers.get_mut(&batch.key) {
            server.open.insert(path.to_path_buf(), batch.version);
            send_change(server, path, batch);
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
/// The `params` of one question.
///
/// Every one of them names the file; most add the position, and the four that
/// need more read it out of the [`Detail`] they were given. `complaints` are
/// the server's own last words about this file, which only a code action asks
/// for — the protocol says the context of one is the diagnostics *it*
/// published, and this is where they are handed back.
fn query_params(
    path: &Path,
    kind: Ask,
    line: usize,
    character: usize,
    detail: &Detail,
    complaints: Vec<Value>,
) -> Value {
    let uri = json!({ "uri": file_uri(path) });
    let at = json!({ "line": line, "character": character });
    let span = |span: &Span| {
        json!({
            "start": { "line": span.line, "character": span.character },
            "end": { "line": span.end_line, "character": span.end_character },
        })
    };
    match (kind, detail) {
        // About the file rather than a position: a `position` here would be a
        // field the protocol does not define.
        (Ask::Symbols, _) => json!({ "textDocument": uri }),
        // About a word rather than a file at all: the only question here that
        // names neither.
        (Ask::Named, Detail::Name(query)) => json!({ "query": query }),
        (Ask::References, _) => json!({
            "textDocument": uri,
            "position": at,
            "context": { "includeDeclaration": true },
        }),
        (Ask::Rename, Detail::Name(name)) => json!({
            "textDocument": uri,
            "position": at,
            "newName": name,
        }),
        // The run, and what the server already said about it. `only` is left
        // out on purpose: a list of every kind of thing that can be done here
        // is the question, and narrowing it to quick fixes would hide the
        // refactor that is the reason somebody selected three lines.
        (Ask::Actions, Detail::Run(run)) => {
            // Only the complaints that overlap what was asked about. A file
            // with two hundred squiggles would otherwise send all of them to
            // ask about one line.
            let touching: Vec<Value> = complaints
                .into_iter()
                .filter(|item| item.get("range").is_some_and(|r| overlaps(r, run)))
                .collect();
            json!({
                "textDocument": uri,
                "range": span(run),
                "context": { "diagnostics": touching },
            })
        }
        (Ask::Format, Detail::Layout { width, spaces, run }) => {
            let options = json!({
                "tabSize": width,
                "insertSpaces": spaces,
                // What every formatter does anyway, said out loud so the ones
                // that ask do not have to guess: a file this editor wrote ends
                // its last line, and neither trailing spaces nor blank lines
                // at the end are anybody's intent.
                "trimTrailingWhitespace": true,
                "insertFinalNewline": true,
                "trimFinalNewlines": true,
            });
            match run {
                Some(run) => json!({ "textDocument": uri, "range": span(run), "options": options }),
                None => json!({ "textDocument": uri, "options": options }),
            }
        }
        _ => json!({ "textDocument": uri, "position": at }),
    }
}

/// Whether a protocol range overlaps a span of ours. Line and column, in the
/// coordinates both are already written in.
fn overlaps(range: &Value, span: &Span) -> bool {
    let point = |field: &str| -> Option<(usize, usize)> {
        let at = range.get(field)?;
        Some((
            at.get("line")?.as_u64()? as usize,
            at.get("character")?.as_u64()? as usize,
        ))
    };
    let (Some(start), Some(end)) = (point("start"), point("end")) else {
        return false;
    };
    let asked = ((span.line, span.character), (span.end_line, span.end_character));
    // Touching at a point counts: the caret sitting at the first character of
    // a squiggle is the caret on the squiggle.
    start <= asked.1 && asked.0 <= end
}

/// What a server asking for a section of its settings is given.
///
/// The dotted path into what `lsp.json` says about it — `rust-analyzer.cargo`
/// is `settings["rust-analyzer"]["cargo"]` — with the server's own name at the
/// front of it optional, because a person writing the file writes what is
/// under the server, not the server's name again. A path that leads nowhere is
/// `null`, which every server reads as "you were told nothing, use your own
/// default".
pub fn section_of(settings: &Value, section: &str) -> Value {
    let walk = |from: &Value, parts: &[&str]| -> Option<Value> {
        let mut at = from;
        for part in parts {
            at = at.get(part)?;
        }
        Some(at.clone())
    };
    let parts: Vec<&str> = section.split('.').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return settings.clone();
    }
    walk(settings, &parts)
        .or_else(|| walk(settings, &parts[1..]))
        .unwrap_or(Value::Null)
}

fn provides(caps: &Value, kind: Ask, detail: &Detail) -> bool {
    let field = match kind {
        Ask::Hover => "hoverProvider",
        Ask::Definition => "definitionProvider",
        Ask::TypeDefinition => "typeDefinitionProvider",
        Ask::Implementation => "implementationProvider",
        Ask::Declaration => "declarationProvider",
        Ask::References => "referencesProvider",
        Ask::Symbols => "documentSymbolProvider",
        Ask::Named => "workspaceSymbolProvider",
        Ask::Occurrences => "documentHighlightProvider",
        Ask::Complete => "completionProvider",
        Ask::Signature => "signatureHelpProvider",
        // `prepareRename` is not a provider of its own: it is a flag on the
        // rename one, and a server that does not set it is a server that
        // answers `rename` and not the question before it.
        Ask::Naming => {
            return caps
                .get("renameProvider")
                .and_then(|r| r.get("prepareProvider"))
                .and_then(|p| p.as_bool())
                .unwrap_or(false)
        }
        Ask::Rename => "renameProvider",
        Ask::Actions => "codeActionProvider",
        Ask::Format => match detail {
            Detail::Layout { run: Some(_), .. } => "documentRangeFormattingProvider",
            _ => "documentFormattingProvider",
        },
        Ask::Execute => "executeCommandProvider",
    };
    !matches!(caps.get(field), Some(Value::Bool(false)))
}

/// How many files a server may be holding open on our account.
const BORROWED: usize = 8;

/// And how big one of them may be. A declaration file is a few hundred
/// kilobytes; anything past this is not a file a question was meant to be
/// answered from, and reading it would cost more than the answer is worth.
const MAX_BORROW: usize = 8 * 1024 * 1024;

/// Tell the server about a file nobody here has open, so that it can answer a
/// question about it.
///
/// This is what makes "where is this type declared" answerable at all: the
/// declaration is in a `.d.ts` in `node_modules`, nobody is looking at it, and
/// a server answers about the files it has been told about and no others.
///
/// The file's own `languageId`, not the asking language's — a `.d.ts` reached
/// from a JavaScript file is TypeScript, whichever server the question goes
/// to. Version zero: it is what is on disk, and nobody here is editing it.
fn borrow(server: &mut Server, path: &Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    if text.len() > MAX_BORROW {
        return;
    }
    let params = json!({
        "textDocument": {
            "uri": file_uri(path),
            "languageId": open_id(Language::from_path(path)),
            "version": 0,
            "text": text,
        }
    });
    send_notification(server, "textDocument/didOpen", params);
    server.open.insert(path.to_path_buf(), 0);
    server.borrowed.push_back(path.to_path_buf());
    while server.borrowed.len() > BORROWED {
        let Some(old) = server.borrowed.pop_front() else { break };
        server.open.remove(&old);
        server.diagnostics.remove(&old);
        send_notification(server, "textDocument/didClose", json!({
            "textDocument": { "uri": file_uri(&old) }
        }));
    }
}

/// Give one back, because the editor is about to open it properly. Two
/// `didOpen`s for one file is a thing no server is promised, and the second
/// one carries a rope somebody is editing rather than what is on disk.
fn give_back(server: &mut Server, path: &Path) {
    let Some(at) = server.borrowed.iter().position(|held| held == path) else {
        return;
    };
    server.borrowed.remove(at);
    server.open.remove(path);
    send_notification(server, "textDocument/didClose", json!({
        "textDocument": { "uri": file_uri(path) }
    }));
}

fn send_notification(server: &mut Server, method: &str, params: Value) {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    if server.initialized {
        let _ = server.writer.send(msg);
    } else {
        server.queued.push(msg);
    }
}

/// Where a server is *run*, which is not the same question as what it is
/// rooted at.
///
/// The root says where to look for a manifest, and it may be a guess: a file
/// under no folder on the sidebar is rooted at its own directory, so that a
/// server has somewhere to look at all. The working directory is where
/// everything the server shells out to runs — a build script, a formatter, a
/// linter reading a relative config — and a guess is not good enough for that.
/// So a root the user actually put on a sidebar is used, and anything else
/// runs in a folder of ours under the system's temp directory.
///
/// This is the whole reason `Window::workspace` went: a file opened from home
/// used to root a server at home, and everything that server ran, ran there.
fn working_dir(root: Option<&Path>, on_show: &[PathBuf]) -> Option<PathBuf> {
    match root.filter(|root| on_show.iter().any(|shown| shown == *root)) {
        Some(root) => Some(root.to_path_buf()),
        None => crate::user::subprocess_dir(),
    }
}

/// The server for this language in this project, started if it is not running.
///
/// The language is what says *which* server and how to start it; the server
/// itself is shared with every other language that resolves to the same argv,
/// which is what [`Key`] is keyed by.
fn ensure<'a>(
    servers: &'a mut HashMap<Key, Server>,
    language: Language,
    root: Root,
    on_show: &[PathBuf],
    self_tx: &Sender<LspMessage>,
    actions: &Sender<Action>,
    tuning: &Tuning,
) -> Option<&'a mut Server> {
    let Some(key) = key_of(language, root) else {
        // No server known for the language at all, so nothing to say about it
        // to anybody else: this one is per language, not per server.
        let _ = actions.send(Action::LspStatusChanged {
            language,
            status: LspStatus::NotConfigured,
        });
        return None;
    };
    if servers.contains_key(&key) {
        return servers.get_mut(&key);
    }
    let root = key.1.clone();
    let root = root.as_deref();
    let specs = specs_for(language);
    if specs.is_empty() {
        let _ = actions.send(Action::LspStatusChanged {
            language,
            status: LspStatus::NotConfigured,
        });
        return None;
    }

    announce(actions, &key.0, LspStatus::Starting(specs[0].command.clone()));

    // Down the list until one of them is installed. Only "not found" moves on:
    // a server that exists and failed for its own reasons is the answer, and
    // silently falling through to a different one would hide that.
    let mut child = None;
    let mut spec_command = specs[0].command.clone();
    let mut last_error: Option<LspStatus> = None;
    for spec in &specs {
        // What `lsp.json` says about this one, if anything: the arguments it
        // is to be started with instead of ours, and the environment it wants
        // on top of the environment it needs. Both are read here rather than
        // in `specs_for`, which answers about the registry and knows nothing
        // about the user's file.
        let said = tuning.of(&spec.command);
        let args: Vec<String> = match said.map(|s| &s.args) {
            Some(args) if !args.is_empty() => args.clone(),
            _ => spec.args.clone(),
        };
        // What we installed for ourselves, else what `PATH` has.
        let mut command = Command::new(resolve(&spec.command));
        command
            .args(&args)
            .envs(spec.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .envs(said.into_iter().flat_map(|s| s.env.iter()).map(|(k, v)| (k.as_str(), v.as_str())))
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
        if let Some(dir) = working_dir(root, on_show) {
            command.current_dir(dir);
        }
        match command.spawn() {
            Ok(c) => {
                // Before a word is said to it, so nothing it forks is left in
                // our unit. Failing that, it runs where it is, as it always did.
                #[cfg(target_os = "linux")]
                if let Err(why) = super::scope::adopt(c.id(), &spec.command) {
                    eprintln!("{}: not in a scope of its own: {why}", spec.command);
                }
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
        announce(actions, &key.0, status);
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
        .name(format!("lsp-reader-{}", label_of(&key.0)))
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

    let root_uri = root.map(dir_uri);
    // What this server wants said at startup, which is different for every one
    // of them and is therefore not the editor's to know: it is what
    // `lsp.json` says under this server's name. The template ships the one
    // this editor has actually been bitten by — tsserver decides how much
    // memory it may use from what it is told here, and left to itself on a big
    // enough project it decides to use all of it and node aborts.
    let options = tuning
        .of(&spec_command)
        .map(|s| s.initialization_options.clone())
        .unwrap_or(Value::Null);
    let _ = writer.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "processId": std::process::id(),
            "clientInfo": { "name": "murci", "version": env!("CARGO_PKG_VERSION") },
            "initializationOptions": options,
            "rootUri": root_uri,
            "workspaceFolders": root.map(|w| json!([{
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
                    // The call you are typing inside. Markdown for the same
                    // reason the hover asks for it: what is said about an
                    // argument arrives fenced as often as not.
                    "signatureHelp": {
                        "dynamicRegistration": false,
                        "signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                            // Which argument is active is a property of the
                            // signature, not of the reply, whenever an
                            // overloaded call is involved — and only a client
                            // that says this gets told.
                            "parameterInformation": { "labelOffsetSupport": true },
                            "activeParameterSupport": true,
                        },
                    },
                    // `prepareSupport` is the question asked before the field
                    // opens: what, exactly, is the name here. Without it the
                    // field would open on this editor's idea of a word, which
                    // is right for `foo` and wrong for every language where a
                    // name is not one.
                    "rename": { "dynamicRegistration": false, "prepareSupport": true },
                    // What can be done here. The literal support is what turns
                    // the answer from a list of opaque commands into a list of
                    // titles with kinds — which is what makes it a list worth
                    // reading. No `resolveSupport`: a client that does not ask
                    // for lazy resolution is one every server answers
                    // completely the first time, and the alternative is a
                    // round trip between picking a fix and it happening.
                    "codeAction": {
                        "dynamicRegistration": false,
                        "isPreferredSupport": true,
                        "disabledSupport": true,
                        "codeActionLiteralSupport": {
                            "codeActionKind": {
                                "valueSet": [
                                    "", "quickfix", "refactor", "refactor.extract",
                                    "refactor.inline", "refactor.rewrite", "source",
                                    "source.organizeImports", "source.fixAll",
                                ],
                            },
                        },
                    },
                    "formatting": { "dynamicRegistration": false },
                    "rangeFormatting": { "dynamicRegistration": false },
                },
                "workspace": {
                    "workspaceFolders": true,
                    "configuration": true,
                    // The server changing the user's files: what a code action
                    // that runs a command comes back as. Saying so is what
                    // makes those actions work at all — a server told the
                    // client cannot apply edits will offer the fix and then
                    // have nowhere to put it.
                    "applyEdit": true,
                    "workspaceEdit": {
                        // The ordered shape, which is the only one that can
                        // move a file — and renaming a Rust module moves one.
                        "documentChanges": true,
                        "resourceOperations": ["create", "rename", "delete"],
                        // What to do when part of an edit cannot be applied.
                        // `abort` is the honest answer here: this client
                        // applies what it can to the buffers it holds and says
                        // what it did not do, and claiming transactional
                        // undo it does not have would be worse.
                        "failureHandling": "abort",
                    },
                    "executeCommand": { "dynamicRegistration": false },
                    "didChangeConfiguration": { "dynamicRegistration": false },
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
            borrowed: std::collections::VecDeque::new(),
            pending,
            caps: Value::Null,
            incremental: false,
            diagnostics: HashMap::new(),
            offered: None,
            waiting: std::collections::VecDeque::new(),
            silent: 0,
            next_id: 100,
        },
    );
    servers.get_mut(&key)
}

/// The way to a server's stdin, which its own thread writes.
///
/// A message waits as the text it will be written as, not as a `Value`: a
/// tree costs many times its text, and a server too busy to read (indexing)
/// leaves a `didChange` and a question per keystroke waiting here.
#[derive(Clone)]
struct Writer(Sender<String>);

impl Writer {
    fn send(&self, msg: Value) -> Result<(), crossbeam_channel::SendError<String>> {
        self.0.send(msg.to_string())
    }
}

/// A dedicated writer thread: a server that stops reading its stdin must never
/// block the supervisor.
fn spawn_writer(mut stdin: ChildStdin) -> Writer {
    let (tx, rx) = crossbeam_channel::unbounded::<String>();
    std::thread::spawn(move || {
        while let Ok(body) = rx.recv() {
            if write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).is_err() {
                break;
            }
            if stdin.flush().is_err() {
                break;
            }
        }
    });
    Writer(tx)
}

/// The largest message this will read from a server, in bytes.
///
/// A `Content-Length` is a number written by another program, and the buffer
/// for it used to be allocated on that word alone. Every question asked here
/// is about one file or one project's symbol names; anything past this is a
/// server that has lost its place in its own stream, and the answer to that is
/// to stop reading it rather than to make room.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;

/// How large a message buffer is worth keeping between messages. Past this the
/// buffer is let go rather than held for the rest of the session.
const KEEP_BUFFER: usize = 1024 * 1024;

fn read_loop(
    // Any reader, so the loop can be tested with a pipe of bytes rather than
    // only with a server on the end of it: what it does with a header nobody
    // should send is exactly what a test wants to pin.
    stdout: impl std::io::Read,
    key: Key,
    supervisor: Sender<LspMessage>,
    actions: Sender<Action>,
    writer: Writer,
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
    // One buffer for every message this server ever sends, rather than one
    // allocation per message: a server publishing diagnostics as a project
    // builds sends thousands of them.
    let mut body: Vec<u8> = Vec::new();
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
        // The length is the *server's* word for how much to allocate, and
        // until this it was believed: a header saying a terabyte was a
        // terabyte asked for, and `panic = "abort"` means the editor goes with
        // it. Nothing this side of it asks a question whose answer is anywhere
        // near [`MAX_MESSAGE`] — the largest is a workspace symbol list — so a
        // header past that is a server this cannot talk to rather than a
        // message to make room for.
        if len > MAX_MESSAGE {
            let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                key,
                format!("message of {len} bytes, past what this reads"),
            )));
            return;
        }
        body.clear();
        body.resize(len, 0);
        if reader.read_exact(&mut body).is_err() {
            let _ = supervisor.send(LspMessage::Internal(Internal::Exited(
                key,
                why("truncated message"),
            )));
            return;
        }
        let parsed = serde_json::from_slice::<Value>(&body);
        // A reply that was once enormous must not leave its buffer that way
        // for the rest of the session; anything ordinary is kept and reused.
        if body.capacity() > KEEP_BUFFER {
            body = Vec::new();
        }
        let Ok(msg) = parsed else {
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
                let Some((request, kind, about)) = pending.lock().ok().and_then(|mut m| m.remove(&id))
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
                            Ask::Named => {
                                let named = parse_named(result);
                                match named.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Named(named),
                                }
                            }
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
                            Ask::Signature => match parse_signature(result) {
                                Some(signature) => LspReply::Signature(signature),
                                None => LspReply::Empty,
                            },
                            Ask::Naming => match parse_naming(result) {
                                Some((span, placeholder)) => {
                                    LspReply::Naming { span, placeholder }
                                }
                                None => LspReply::Empty,
                            },
                            // A rename and a code action carrying an edit are
                            // the same answer: a `WorkspaceEdit`.
                            Ask::Rename => {
                                let fixes = parse_workspace_edit(result);
                                match fixes.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Edits(fixes),
                                }
                            }
                            Ask::Actions => {
                                let (rows, raw) = parse_code_actions(result);
                                // The offers themselves stay with the worker:
                                // running one is handing it back untouched.
                                let _ = supervisor.send(LspMessage::Internal(Internal::Offered(
                                    key.clone(),
                                    request,
                                    raw,
                                )));
                                match rows.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Actions(rows),
                                }
                            }
                            Ask::Format => {
                                let edits = parse_edits(result);
                                match edits.is_empty() {
                                    true => LspReply::Empty,
                                    false => LspReply::Edits(vec![Fix::Edit {
                                        path: about.clone(),
                                        edits,
                                    }]),
                                }
                            }
                            // A command run on the server's side answers with
                            // nothing worth showing; what it *changed* arrives
                            // separately, as a request to apply an edit.
                            Ask::Execute => LspReply::Done,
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
                    // The server's own words, kept for the code action that
                    // will be asked about them, before ours are made out of
                    // them. Both from the one message: a second copy asked for
                    // later would be a copy of something else.
                    if let Some(path) = params
                        .get("uri")
                        .and_then(|u| u.as_str())
                        .and_then(uri_to_path)
                    {
                        let raw = params
                            .get("diagnostics")
                            .and_then(|d| d.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let _ = supervisor.send(LspMessage::Internal(Internal::Published(
                            key.clone(),
                            path,
                            raw,
                        )));
                    }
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
                    let _ = actions.send(Action::Error(format!("{}: {text}", label_of(&key.0))));
                }
            }
            // The server changing the user's files, which is what a code
            // action that runs a command comes to: it does the work on its
            // side and sends back the edits it wants made.
            //
            // Answered `applied` before it has been: what applies it is the UI
            // thread, several channel hops away, and the alternative is
            // holding a language server's request open across a frame. What
            // the answer is *for* is a server deciding whether to try
            // something else, and there is nothing else for it to try — the
            // edits are on their way to the one place that can apply them.
            (Some("workspace/applyEdit"), Some(id)) => {
                let fixes = msg
                    .get("params")
                    .and_then(|p| p.get("edit"))
                    .map(parse_workspace_edit)
                    .unwrap_or_default();
                let _ = writer.send(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "applied": !fixes.is_empty() },
                }));
                if !fixes.is_empty() {
                    let _ = actions.send(Action::LspApplyEdit { fixes });
                }
            }
            // What it was configured with. Answered by the supervisor, which
            // is where what the user said lives — see [`Internal::Configure`].
            (Some("workspace/configuration"), Some(id)) => {
                let sections: Vec<Option<String>> = msg
                    .get("params")
                    .and_then(|p| p.get("items"))
                    .and_then(|i| i.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| {
                                item.get("section")
                                    .and_then(|s| s.as_str())
                                    .map(str::to_string)
                            })
                            .collect()
                    })
                    .unwrap_or_else(|| vec![None]);
                let _ = supervisor.send(LspMessage::Internal(Internal::Configure(
                    key.clone(),
                    id.clone(),
                    sections,
                )));
            }
            // Server-to-client request: it will wait forever if we stay silent.
            (Some(m), Some(id)) => {
                let result = match m {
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

/// One protocol range, in the coordinates everything here is written in.
fn parse_span(range: &Value) -> Option<Span> {
    let number = |at: &Value, field: &str| at.get(field).and_then(Value::as_u64).unwrap_or(0) as usize;
    let (start, end) = (range.get("start")?, range.get("end")?);
    Some(Span {
        line: number(start, "line"),
        character: number(start, "character"),
        end_line: number(end, "line"),
        end_character: number(end, "character"),
    })
}

/// A list of `TextEdit`s for one file, newest-first order preserved.
///
/// Sorted by where they start, which is not how servers send them — several
/// answer a rename bottom-up because that is the order the edits apply in on a
/// naive client. This one applies them itself and needs to know they do not
/// overlap, and both of those are questions about a sorted list.
fn parse_edits(value: &Value) -> Vec<(Span, String)> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<(Span, String)> = items
        .iter()
        .filter_map(|item| {
            let span = parse_span(item.get("range")?)?;
            let text = item.get("newText").and_then(|t| t.as_str()).unwrap_or_default();
            Some((span, text.to_string()))
        })
        .collect();
    out.sort_by_key(|(span, _)| (span.line, span.character));
    out
}

/// A `WorkspaceEdit`, in either of the two shapes the protocol has for one.
///
/// `changes` is a map of uri to edits and says nothing about order;
/// `documentChanges` is a list, may carry the version each file was computed
/// against, and is the only one that can move a file. Both come out as the
/// same list — the state applies it the same way either way, and a client that
/// understood only the older shape would silently drop the file move that
/// makes renaming a Rust module work.
fn parse_workspace_edit(edit: &Value) -> Vec<Fix> {
    let mut out = Vec::new();
    if let Some(changes) = edit.get("documentChanges").and_then(|c| c.as_array()) {
        for change in changes {
            match change.get("kind").and_then(|k| k.as_str()) {
                Some("rename") => {
                    let from = change.get("oldUri").and_then(|u| u.as_str()).and_then(uri_to_path);
                    let to = change.get("newUri").and_then(|u| u.as_str()).and_then(uri_to_path);
                    if let (Some(from), Some(to)) = (from, to) {
                        out.push(Fix::Moved { from, to });
                    }
                }
                Some("create") => {
                    if let Some(path) = change.get("uri").and_then(|u| u.as_str()).and_then(uri_to_path) {
                        out.push(Fix::Create(path));
                    }
                }
                Some("delete") => {
                    if let Some(path) = change.get("uri").and_then(|u| u.as_str()).and_then(uri_to_path) {
                        out.push(Fix::Delete(path));
                    }
                }
                // No `kind` is a `TextDocumentEdit`: the file it is about is
                // inside, and its version is the server saying which text it
                // computed against. The version is not read here — the state
                // knows what its own buffer is at, and that is the copy the
                // answer has to still be true of.
                _ => {
                    let uri = change
                        .get("textDocument")
                        .and_then(|d| d.get("uri"))
                        .and_then(|u| u.as_str())
                        .and_then(uri_to_path);
                    let edits = change.get("edits").map(parse_edits).unwrap_or_default();
                    if let (Some(path), false) = (uri, edits.is_empty()) {
                        out.push(Fix::Edit { path, edits });
                    }
                }
            }
        }
        return out;
    }
    if let Some(changes) = edit.get("changes").and_then(|c| c.as_object()) {
        for (uri, edits) in changes {
            let Some(path) = uri_to_path(uri) else { continue };
            let edits = parse_edits(edits);
            if !edits.is_empty() {
                out.push(Fix::Edit { path, edits });
            }
        }
    }
    out
}

/// What `prepareRename` said there is to rename here.
///
/// Three shapes: a bare range, a range with the text to open the field on, and
/// `{ defaultBehavior: true }` — which is the server saying "whatever word
/// your own idea of a word is". The last answers `None`, and the caller falls
/// back to exactly that.
fn parse_naming(result: &Value) -> Option<(Span, String)> {
    if let Some(range) = result.get("range") {
        let span = parse_span(range)?;
        let text = result
            .get("placeholder")
            .and_then(|p| p.as_str())
            .unwrap_or_default();
        return Some((span, text.to_string()));
    }
    let span = parse_span(result)?;
    Some((span, String::new()))
}

/// What can be done here, as the server listed it.
///
/// The raw items go back to the supervisor to be kept: what *runs* one of
/// these is the item itself, given back untouched. This is only what the list
/// says on the screen.
fn parse_code_actions(result: &Value) -> (Vec<CodeAction>, Vec<Value>) {
    let Some(items) = result.as_array() else {
        return (Vec::new(), Vec::new());
    };
    let mut rows = Vec::new();
    let mut raw = Vec::new();
    for item in items {
        // A bare `Command` is still a row: servers that predate code action
        // literals answer with them, and one of them is "organize imports".
        let title = item
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        rows.push(CodeAction {
            title,
            kind: item
                .get("kind")
                .and_then(|k| k.as_str())
                .unwrap_or_default()
                .to_string(),
            preferred: item
                .get("isPreferred")
                .and_then(|p| p.as_bool())
                .unwrap_or(false),
            disabled: item
                .get("disabled")
                .and_then(|d| d.get("reason"))
                .and_then(|r| r.as_str())
                .map(str::to_string),
        });
        raw.push(item.clone());
    }
    (rows, raw)
}

/// The call the caret is inside, and which argument it is at.
///
/// The active parameter is a run of the signature's own label, which the
/// protocol says in either of two ways: a pair of UTF-16 offsets into the
/// label, or the parameter's text to be found in it. Both come out as a run of
/// *chars*, because what reads it next is a string this side owns.
fn parse_signature(result: &Value) -> Option<Signature> {
    let signatures = result.get("signatures")?.as_array()?;
    if signatures.is_empty() {
        return None;
    }
    let index = result
        .get("activeSignature")
        .and_then(|i| i.as_u64())
        .unwrap_or(0) as usize;
    let index = index.min(signatures.len() - 1);
    let signature = &signatures[index];
    let label = signature.get("label")?.as_str()?.to_string();
    let parameters = signature
        .get("parameters")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    // The signature's own idea of which argument is active beats the reply's,
    // which is what the protocol says and what an overloaded call needs.
    let active = signature
        .get("activeParameter")
        .or_else(|| result.get("activeParameter"))
        .and_then(|i| i.as_u64())
        .map(|i| i as usize);
    let parameter = active.and_then(|i| parameters.get(i));
    let run = parameter.and_then(|p| p.get("label")).and_then(|label_value| {
        match label_value {
            // A pair of UTF-16 offsets into the label. Turned into chars by
            // counting through the label once, which is a line.
            Value::Array(pair) => {
                let (from, to) = (pair.first()?.as_u64()? as usize, pair.get(1)?.as_u64()? as usize);
                let mut chars = (0usize, 0usize);
                let mut units = 0usize;
                for (n, c) in label.chars().enumerate() {
                    if units == from {
                        chars.0 = n;
                    }
                    if units == to {
                        chars.1 = n;
                        break;
                    }
                    units += c.len_utf16();
                    chars.1 = n + 1;
                }
                (chars.0 < chars.1).then_some(chars)
            }
            // Or the text itself, to be found in the label.
            Value::String(text) => {
                let at = label.find(text.as_str())?;
                let from = label[..at].chars().count();
                Some((from, from + text.chars().count()))
            }
            _ => None,
        }
    });
    // What is said about the argument, or about the signature when nothing is
    // said about the argument: a call with no per-parameter documentation
    // still has a sentence above it worth reading.
    let doc = parameter
        .and_then(|p| p.get("documentation"))
        .or_else(|| signature.get("documentation"))
        .map(markup_text)
        .unwrap_or_default();
    Some(Signature {
        label,
        active: run,
        doc,
        index,
        count: signatures.len(),
    })
}

/// A `string | MarkupContent`, as the string in it.
fn markup_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(_) => value
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// What `workspace/symbol` answered: a name and where it is written, in the
/// order the server ranked them.
///
/// Both shapes the protocol allows — a `SymbolInformation` with a whole
/// `location`, and a `WorkspaceSymbol` whose location may be a bare `uri` with
/// no range, which is the server saying "ask me to resolve it". A bare one is
/// kept, pointing at the top of the file: the caller is chasing a *name* and
/// the file it is declared in is most of the answer.
fn parse_named(result: &Value) -> Vec<(String, Loc)> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let Some(location) = item.get("location") else {
            continue;
        };
        let Some(path) = location
            .get("uri")
            .and_then(|u| u.as_str())
            .and_then(uri_to_path)
        else {
            continue;
        };
        let start = location.get("range").and_then(|r| r.get("start"));
        out.push((
            name.to_string(),
            Loc {
                path,
                line: start
                    .and_then(|s| s.get("line"))
                    .and_then(|l| l.as_u64())
                    .unwrap_or(0) as usize,
                character: start
                    .and_then(|s| s.get("character"))
                    .and_then(|c| c.as_u64())
                    .unwrap_or(0) as usize,
            },
        ));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// One server per project, not one per language. `typescript-language-server`
    /// answers for all three of the languages it is listed under, so all three
    /// share a key and therefore a process — which is also what makes a `.d.ts`
    /// named by a JavaScript answer a file that server already knows about.
    /// A `Content-Length` is a number another program wrote, and it used to be
    /// believed: `vec![0u8; len]` on the server's word alone. A header saying
    /// a terabyte asked the allocator for a terabyte, and with `panic =
    /// "abort"` the editor goes down with it — a wedged server taking the
    /// user's unsaved work with it, over a number in a header.
    ///
    /// Now it is a server this cannot talk to: the reader says so and stops,
    /// which the supervisor already handles as a server that ended, restarting
    /// it and reopening the files. And an ordinary message still parses.
    #[test]
    fn a_header_promising_more_than_can_be_read_ends_the_conversation() {
        let key: Key = ("test-server".to_string(), None);
        let plumbing = || {
            let (supervisor, heard) = crossbeam_channel::unbounded::<LspMessage>();
            let (actions, _actions_rx) = crossbeam_channel::unbounded::<Action>();
            let (writer, _writer_rx) = crossbeam_channel::unbounded::<String>();
            (supervisor, heard, actions, Writer(writer), _actions_rx, _writer_rx)
        };

        // Sixty-four megabytes is far past anything asked for here; a
        // petabyte is a server that has lost its place in its own stream.
        let (supervisor, heard, actions, writer, _a, _w) = plumbing();
        read_loop(
            std::io::Cursor::new(b"Content-Length: 1125899906842624\r\n\r\n".to_vec()),
            key.clone(),
            supervisor,
            actions,
            writer,
            Arc::new(Mutex::new(String::new())),
            Arc::new(Mutex::new(HashMap::new())),
        );
        let said = heard.try_iter().find_map(|msg| match msg {
            LspMessage::Internal(Internal::Exited(_, why)) => Some(why),
            _ => None,
        });
        let said = said.expect("the reader gave up on it");
        assert!(said.contains("past what this reads"), "{said}");

        // And a message of an ordinary size is read and handed on: the reply
        // to a request that is in the map comes back as that request's answer.
        let (supervisor, heard, actions, writer, actions_rx, _w) = plumbing();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        pending
            .lock()
            .unwrap()
            .insert(7, (99, Ask::Hover, PathBuf::from("/tmp/x.rs")));
        let body = json!({ "jsonrpc": "2.0", "id": 7, "result": { "contents": "the word" } })
            .to_string();
        let msg = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        read_loop(
            std::io::Cursor::new(msg.into_bytes()),
            key,
            supervisor,
            actions,
            writer,
            Arc::new(Mutex::new(String::new())),
            pending,
        );
        let answer = actions_rx.try_iter().find_map(|action| match action {
            Action::LspReply { request, reply } => Some((request, reply)),
            _ => None,
        });
        let (request, reply) = answer.expect("the hover was answered");
        assert_eq!(request, 99);
        assert!(matches!(&reply, LspReply::Hover(text) if text == "the word"), "{reply:?}");
        // The reader ran off the end of the pipe, which is a server that
        // closed its stdout — said once, and not as a failure of the message.
        assert!(heard.try_iter().count() >= 1);
    }

    #[test]
    fn the_languages_one_server_answers_for_share_it() {
        let js = server_id(Language::JavaScript).expect("a server for JavaScript");
        assert_eq!(server_id(Language::TypeScript).as_ref(), Some(&js));
        assert_eq!(server_id(Language::Tsx).as_ref(), Some(&js));
        assert_ne!(server_id(Language::Rust), Some(js.clone()));
        // And the fan-out is the same relation read backwards: a status is
        // about the server, and it is filed against every language it answers
        // for.
        let shared = languages_of(&js);
        assert!(shared.contains(&Language::JavaScript));
        assert!(shared.contains(&Language::TypeScript));
        assert!(shared.contains(&Language::Tsx));
        assert!(!shared.contains(&Language::Rust));
        // A language nobody has a server for has no key at all, and so cannot
        // collide with one that has.
        assert_eq!(server_id(Language::PlainText), None);
        assert!(languages_of("").is_empty());
        // The command is what a sentence calls it; the arguments are only
        // there to keep two servers apart.
        assert_eq!(
            label_of("typescript-language-server --stdio"),
            "typescript-language-server"
        );
    }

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
        assert!(provides(&caps, Ask::Hover, &Detail::None));
        assert!(provides(&caps, Ask::Symbols, &Detail::None), "options are a yes");
        assert!(!provides(&caps, Ask::References, &Detail::None), "and false is the only no");
        assert!(provides(&caps, Ask::Definition, &Detail::None), "absent is not refused");
        assert!(provides(&Value::Null, Ask::Hover, &Detail::None), "nor is a server that said nothing");
    }

    /// A `WorkspaceEdit` has two shapes and only one of them can move a file.
    /// Both come out as the same list, or renaming a Rust module would change
    /// every mention of the name and leave the file called what it was.
    #[test]
    fn a_workspace_edit_arrives_in_two_shapes_and_leaves_in_one() {
        let range = json!({
            "start": { "line": 2, "character": 4 },
            "end": { "line": 2, "character": 7 },
        });
        let older = json!({
            "changes": { "file:///tmp/one.rs": [{ "range": range, "newText": "new" }] },
        });
        let newer = json!({
            "documentChanges": [
                {
                    "textDocument": { "uri": "file:///tmp/one.rs", "version": 3 },
                    "edits": [{ "range": range, "newText": "new" }],
                },
                { "kind": "rename", "oldUri": "file:///tmp/one.rs", "newUri": "file:///tmp/two.rs" },
                { "kind": "delete", "uri": "file:///tmp/gone.rs" },
            ],
        });
        let edit = Fix::Edit {
            path: PathBuf::from("/tmp/one.rs"),
            edits: vec![(
                Span { line: 2, character: 4, end_line: 2, end_character: 7 },
                "new".to_string(),
            )],
        };
        assert_eq!(parse_workspace_edit(&older), vec![edit.clone()]);
        assert_eq!(
            parse_workspace_edit(&newer),
            vec![
                edit,
                Fix::Moved {
                    from: PathBuf::from("/tmp/one.rs"),
                    to: PathBuf::from("/tmp/two.rs"),
                },
                // Carried rather than dropped: what is not done is said, and
                // an answer that quietly lost half of itself is worse.
                Fix::Delete(PathBuf::from("/tmp/gone.rs")),
            ]
        );
    }

    /// Which argument you are at is a run of the signature's own label, and
    /// the protocol says it two ways: a pair of UTF-16 offsets, or the text to
    /// find. Both have to come out as the same run of chars, and the offsets
    /// are not char offsets the moment there is a character above the BMP in
    /// the line.
    #[test]
    fn the_active_argument_is_found_by_offsets_or_by_text() {
        let label = "fn plot(🌍: World, scale: f32)";
        // Where the argument is, in the two ways of counting. The globe is one
        // char and two UTF-16 units, so from there on the two disagree — which
        // is the whole of what this is about.
        let at = label.find("scale").expect("it is in there");
        let chars = label[..at].chars().count();
        let units: usize = label[..at].chars().map(char::len_utf16).sum();
        assert_ne!(chars, units, "or the test is not testing anything");
        let by_text = json!({
            "signatures": [{
                "label": label,
                "parameters": [{ "label": "scale: f32" }],
                "activeParameter": 0,
            }],
        });
        let found = parse_signature(&by_text).expect("a signature");
        let (from, to) = found.active.expect("an argument");
        assert_eq!(&label.chars().skip(from).take(to - from).collect::<String>(), "scale: f32");

        // The same argument, named by where it starts and ends in UTF-16.
        let by_offsets = json!({
            "signatures": [{
                "label": label,
                "parameters": [{ "label": [units, units + 10] }],
            }],
            "activeParameter": 0,
        });
        let found = parse_signature(&by_offsets).expect("a signature");
        assert_eq!(
            found.active,
            Some((chars, chars + 10)),
            "chars, not code units"
        );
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
        let dir = crate::testing::temp_root().join("murci-lsp-echo");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("echo-server.py");
        std::fs::write(&script, ECHO_SERVER).expect("write echo server");
        // Toml, because the other end-to-end test has Lua and the two run at
        // the same time in the same process.
        unsafe {
            std::env::set_var(
                "MURCI_LSP_TOML",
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
        handle.query(7, Ask::Hover, path, Language::Toml, None, 0, 0, Detail::None);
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

    /// A question about a file nobody has open is answerable: the worker tells
    /// the server about it first, out of what is on disk.
    ///
    /// This is the whole of "what is this type" once the answer leads out of
    /// the file being read — the declaration is in a `.d.ts` in a folder
    /// nobody has opened, and a server answers about the files it has been
    /// told about and no others. Its silence looks exactly like "there is
    /// nothing there", which is what made this fail without a sound.
    #[test]
    fn a_question_about_a_file_nobody_has_open_announces_it_first() {
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let dir = crate::testing::temp_root().join("murci-lsp-borrow");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("echo-server.py");
        std::fs::write(&script, ECHO_SERVER).expect("write echo server");
        // Yaml: the other two end-to-end tests have Toml and Lua, and all
        // three run at once in one process, where an environment is shared.
        unsafe {
            std::env::set_var(
                "MURCI_LSP_YAML",
                format!("python3 {}", script.display()),
            );
        }
        let path = dir.join("nobody-has-this-open.yaml");
        std::fs::write(&path, "borrowed: true\n").expect("write the file");

        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        // Straight to the question: no `did_open`, because nothing here is
        // showing that file. The echo server answers a hover with the text it
        // was given, so the answer *is* whether it was given any.
        handle.query(9, Ask::Hover, path, Language::Yaml, None, 0, 0, Detail::None);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let reply = loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!left.is_zero(), "no reply from the server");
            match rx.recv_timeout(left) {
                Ok(Action::LspReply { request: 9, reply }) => break reply,
                Ok(_) => continue,
                Err(_) => panic!("no reply from the server"),
            }
        };
        match reply {
            LspReply::Hover(theirs) => {
                assert_eq!(theirs.trim_end(), "borrowed: true", "it was never told")
            }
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
        let dir = crate::testing::temp_root().join("murci-lsp-test");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("fake-server.py");
        std::fs::write(&script, FAKE_SERVER).expect("write fake server");
        // Lua, because nothing else in the tests goes near it.
        unsafe {
            std::env::set_var(
                "MURCI_LSP_LUA",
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
        handle.query(42, Ask::Hover, path, Language::Lua, None, 0, 9, Detail::None);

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
        let root = crate::testing::temp_root().join("murci-servers-test");
        let _ = std::fs::create_dir_all(root.join("bin"));
        unsafe {
            std::env::set_var("MURCI_SERVERS_DIR", &root);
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
            std::env::remove_var("MURCI_SERVERS_DIR");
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
