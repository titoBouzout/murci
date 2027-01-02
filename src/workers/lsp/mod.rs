//! Language-server client.
//!
//! One subprocess per server and project, supervised on one thread. Adding a
//! server is data ([`candidates`]), not code. Everything the UI thread does here is a
//! channel push; everything that comes back is an `Action`. A server that is
//! missing, slow, or wedged degrades the diagnostics layer and nothing else.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use crossbeam_channel::Sender;
use ropey::Rope;
use serde_json::Value;
use crate::state::action::Action;
use crate::state::document::{Change, Diagnostic};
use crate::syntax::Language;

mod install;
pub mod known;
mod parse;
mod python;
mod registry;
mod relay;
mod sweep;
mod supervisor;
mod transport;
pub mod typescript;

#[cfg(test)]
pub use install::install_plan;
pub use install::{install_plan_of, install_plans, installable, Plan, ARCHIVE};
#[cfg(test)]
pub use install::PlanStep;
pub use known::{known_for, Beside, BESIDE};
pub use known::{by_name, candidates, every, Known};
use known::{also_of, Found};
#[cfg(test)]
pub use registry::environment_of;
#[cfg(test)]
pub use supervisor::initialize;
#[cfg(test)]
pub use transport::greets;
pub use registry::{choices, here, picked, Pick, Registry, REST};
pub use relay::{relay, RELAY};
use parse::*;
use registry::*;
use supervisor::*;
use transport::*;
pub use transport::DRAWN;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspStatus {
    NotConfigured,
    /// `offer` is the one to install: the best of those we can, by preference
    /// one whose installer this machine has.
    NotInstalled { tried: String, offer: Option<String> },
    Starting(String),
    Running(String),
    Failed(String),
    /// Stopped by name, and kept so until restarted.
    Stopped,
}

impl LspStatus {
    pub fn name(&self) -> Option<&str> {
        match self {
            LspStatus::Starting(name) | LspStatus::Running(name) => Some(name),
            _ => None,
        }
    }

    /// What the log says of it, if it is worth a line there.
    pub fn noted(&self) -> Option<String> {
        match self {
            // Said once it runs or does not, by the name of the one that did.
            LspStatus::NotConfigured | LspStatus::Starting(_) => None,
            LspStatus::NotInstalled { tried, .. } => Some(format!("not installed, of {tried}")),
            LspStatus::Running(_) => Some("running".into()),
            LspStatus::Failed(why) => Some(format!("failed: {why}")),
            LspStatus::Stopped => Some("stopped".into()),
        }
    }
}

/// Who asked the user something (`window/showMessageRequest`): the request,
/// and the one process waiting for its answer.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerQuestion {
    /// The server, as the registry spells it.
    pub server: ServerId,
    /// The command that is running for it: what its dialog is titled by.
    pub command: String,
    pub root: Root,
    pid: u32,
    /// The protocol's, handed back untouched.
    id: Value,
}

impl ServerQuestion {
    /// The server that asked.
    pub fn by(&self) -> Key {
        (self.server.clone(), self.root.clone())
    }
    /// Whether this was asked by the process with this pid.
    pub fn asked_by(&self, pid: u32) -> bool {
        self.pid == pid
    }
}

#[cfg(test)]
impl ServerQuestion {
    pub fn about(server: &str) -> ServerQuestion {
        ServerQuestion::of(server, 0)
    }
    pub fn of(server: &str, pid: u32) -> ServerQuestion {
        ServerQuestion { server: server.into(), command: server.into(), root: None, pid, id: Value::Null }
    }
}

/// What can be done to a running server by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerOp {
    /// Kill it and start it again with what `lsp.json` says now, its files
    /// announced to the new one.
    Restart,
    /// Kill it, and keep it stopped until it is restarted.
    Stop,
    /// What it has written lately (`Action::LspLog`).
    Log,
}

// No `label` here. Each of these reads differently where it is shown — one is
// a button, one is silence, the rest are a few words on the status line — and a
// single string for all of them is how "rust-analyzer" ended up on the line as if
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
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum Ask {
    Hover,
    Definition,
    TypeDefinition,
    Implementation,
    Declaration,
    References,
    /// Everything this file *declares*, as the server names it. It asks
    /// about the whole document, so there is nothing to point at and the
    /// position sent with it is ignored.
    Symbols,
    /// What the *project* declares under a name (`workspace/symbol`). About
    /// a word, which it carries in its [`Detail`]: one typed into the palette,
    /// or a type written inside an answer, which is text this editor composed
    /// and has no file behind it.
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
    /// The rest of a completion just accepted (`completionItem/resolve`): the
    /// import it needs, which servers work out for one row and not for all.
    Resolve,
    /// What the server would write between the lines on screen
    /// (`textDocument/inlayHint`): the types nobody wrote down.
    Hints,
    /// What the names on screen are, by their meaning rather than their
    /// spelling (`textDocument/semanticTokens/range`).
    Tokens,
    /// What is wrong with this file, from a server that waits to be asked
    /// (`textDocument/diagnostic`). The worker's own question: nobody outside
    /// it sends one, and its answer goes where a published one does.
    Pull,
    /// What calls the function here, and what it calls. These and the two
    /// after them are two round trips: what is here, then the question about
    /// it ([`Detail::Prepared`]).
    Callers,
    Callees,
    /// What the type here is made from, and what is made from it.
    Supertypes,
    Subtypes,
    /// The offers of one kind for the whole file, of which the first is run
    /// without a list being shown.
    OrganizeImports,
    /// Import every name used and not imported, where there is one place for it.
    AddImports,
    FixAll,
    /// What a server would have run from places in the file: a test, a
    /// generator (`textDocument/codeLens`).
    Lenses,
    /// The rest of an offer that is about to be run (`codeAction/resolve`).
    Unfold,
    /// Where the link written here goes (`textDocument/documentLink`).
    Link,
    /// What else has to change when files move (`workspace/willRenameFiles`).
    Moving,
    /// What else has to change when files go (`workspace/willDeleteFiles`).
    Deleting,
    /// One of the questions of a look through the whole project, which is the
    /// worker's own as well (`sweep`).
    Check,
    /// How a colour is written where one is (`textDocument/colorPresentation`).
    Spell,
    /// What the completion resting under the pick is (`completionItem/resolve`),
    /// which is the same request as [`Ask::Resolve`] about a row not taken yet.
    Describe,
    /// How what was just typed moves the lines around it
    /// (`textDocument/onTypeFormatting`).
    Typed,
    /// What the server changes in a file about to be written
    /// (`textDocument/willSaveWaitUntil`).
    BeforeSave,
    /// What holds each caret, from the inside out (`textDocument/selectionRange`).
    Widen,
    /// The runs of lines that fold (`textDocument/foldingRange`).
    Blocks,
    /// The colours written in the file (`textDocument/documentColor`).
    Colors,
    /// The command of a lens that came without one (`codeLens/resolve`).
    Fill,
}

/// What a question needs beyond the character it is asked at.
///
/// Here rather than in [`Ask`] for the reason that type's comment gives. Most
/// answer `None`: a position is the whole question.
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
    /// In place of a name: the files that declare what a language comes with,
    /// which a server leaves out of the names it finds.
    Builtins,
    /// The run a code action is offered for — what is selected, or the line the
    /// caret is on when nothing is — or the lines hints and tokens are for.
    Run(Span),
    /// How this file is indented, for the formatter being told to lay it out
    /// again — and the run to lay out, when it is not the whole file.
    Layout {
        width: usize,
        spaces: bool,
        /// Whether a file without a final newline is to be given one.
        final_newline: bool,
        run: Option<Span>,
    },
    /// The second round trip of a question about what the first one found.
    Prepared,
    /// The whole file is asked about and these lines are wanted, of a server
    /// that answers about no less.
    Within(Span),
    /// The same, of a server that says what is different since it last did.
    Changed { lines: Span, since: Arc<Painted> },
    /// What a look through the project is asking.
    Check(sweep::Step),
    /// The character a link has to be written over.
    At { line: usize, character: usize },
    /// Which offer is being unfolded, or which lens is being filled in: the
    /// answer it was in, and its place.
    Offer { answer: u64, index: usize },
    /// What was typed, and how the file is indented.
    Typed { text: char, width: usize, spaces: bool },
    /// Every place asked about at once, as lines and columns.
    Places(Vec<(usize, usize)>),
    /// A colour, and what it would be written over.
    Color { rgba: [u8; 4], span: Span },
}

impl Ask {
    /// Whether nobody outside the worker asked, and nobody there is answered.
    pub(super) fn is_own(self) -> bool {
        matches!(self, Ask::Pull | Ask::Check)
    }

    pub fn method(self, detail: &Detail) -> &'static str {
        match self {
            Ask::Hover => "textDocument/hover",
            Ask::Definition => "textDocument/definition",
            Ask::TypeDefinition => "textDocument/typeDefinition",
            Ask::Implementation => "textDocument/implementation",
            Ask::Declaration => "textDocument/declaration",
            Ask::References => "textDocument/references",
            Ask::Symbols => "textDocument/documentSymbol",
            Ask::Named => match detail {
                Detail::Builtins => "workspace/executeCommand",
                _ => "workspace/symbol",
            },
            Ask::Occurrences => "textDocument/documentHighlight",
            Ask::Complete => "textDocument/completion",
            Ask::Signature => "textDocument/signatureHelp",
            Ask::Naming => "textDocument/prepareRename",
            Ask::Rename => "textDocument/rename",
            Ask::Actions | Ask::OrganizeImports | Ask::AddImports | Ask::FixAll => "textDocument/codeAction",
            // The one question with two methods, and the run is what picks:
            // the whole file, or the lines that are selected. A server may
            // answer one and not the other, which is why the capability check
            // reads the detail too.
            Ask::Format => match detail {
                Detail::Layout { run: Some(_), .. } => "textDocument/rangeFormatting",
                _ => "textDocument/formatting",
            },
            Ask::Execute => "workspace/executeCommand",
            Ask::Resolve => "completionItem/resolve",
            Ask::Hints => "textDocument/inlayHint",
            Ask::Tokens => match detail {
                Detail::Within(_) => "textDocument/semanticTokens/full",
                Detail::Changed { .. } => "textDocument/semanticTokens/full/delta",
                _ => "textDocument/semanticTokens/range",
            },
            Ask::Pull => "textDocument/diagnostic",
            Ask::Check => match detail {
                Detail::Check(step) => step.method(),
                _ => "workspace/diagnostic",
            },
            Ask::Callers | Ask::Callees | Ask::Supertypes | Ask::Subtypes | Ask::Link => match (self, detail) {
                (Ask::Callers, Detail::Prepared) => "callHierarchy/incomingCalls",
                (Ask::Callees, Detail::Prepared) => "callHierarchy/outgoingCalls",
                (Ask::Supertypes, Detail::Prepared) => "typeHierarchy/supertypes",
                (Ask::Subtypes, Detail::Prepared) => "typeHierarchy/subtypes",
                (Ask::Link, Detail::Prepared) => "documentLink/resolve",
                (Ask::Link, _) => "textDocument/documentLink",
                (Ask::Callers | Ask::Callees, _) => "textDocument/prepareCallHierarchy",
                _ => "textDocument/prepareTypeHierarchy",
            },
            Ask::Lenses => "textDocument/codeLens",
            Ask::Unfold => "codeAction/resolve",
            Ask::Moving => "workspace/willRenameFiles",
            Ask::Deleting => "workspace/willDeleteFiles",
            Ask::Spell => "textDocument/colorPresentation",
            Ask::Describe => "completionItem/resolve",
            Ask::Typed => "textDocument/onTypeFormatting",
            Ask::BeforeSave => "textDocument/willSaveWaitUntil",
            Ask::Widen => "textDocument/selectionRange",
            Ask::Blocks => "textDocument/foldingRange",
            Ask::Colors => "textDocument/documentColor",
            Ask::Fill => "codeLens/resolve",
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
            Ask::Resolve => "import",
            Ask::Hints => "inlay hints",
            Ask::Tokens => "semantic colors",
            Ask::Pull | Ask::Check => "diagnostics",
            Ask::Callers => "callers",
            Ask::Callees => "calls",
            Ask::Supertypes => "supertypes",
            Ask::Subtypes => "subtypes",
            Ask::OrganizeImports => "imports to organize",
            Ask::AddImports => "missing imports",
            Ask::FixAll => "automatic fixes",
            Ask::Lenses => "code lenses",
            Ask::Unfold => "code action",
            // Only asked where there was no definition, which is still what
            // the user is waiting for.
            Ask::Link => "definition",
            Ask::Moving => "moved files",
            Ask::Deleting => "deleted files",
            Ask::Spell => "way to write that color",
            Ask::Describe => "documentation",
            Ask::Typed => "formatting",
            Ask::BeforeSave => "changes before saving",
            Ask::Widen => "selection",
            Ask::Blocks => "folding",
            Ask::Colors => "colors",
            Ask::Fill => "code lens",
        }
    }

    /// The one kind of offer a question is about, as the protocol names it.
    pub fn only(self) -> Option<&'static str> {
        match self {
            Ask::OrganizeImports => Some("source.organizeImports"),
            Ask::AddImports => Some("source.addMissingImports"),
            Ask::FixAll => Some("source.fixAll"),
            _ => None,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub character: usize,
    pub end_line: usize,
    pub end_character: usize,
}

impl Span {
    pub fn holds(&self, at: (usize, usize)) -> bool {
        (self.line, self.character) <= at && at <= (self.end_line, self.end_character)
    }
}

/// The row a place in the file is inside: the innermost holds it last, in the
/// order of the file.
pub fn symbol_at(symbols: &[Symbol], at: (usize, usize)) -> Option<usize> {
    symbols.iter().rposition(|symbol| symbol.whole.holds(at))
}

/// One thing a file declares, as `textDocument/documentSymbol` reports it.
///
/// LSP-native coordinates, like [`Loc`], and for the same reason: the document
/// is what turns a line and a UTF-16 column into an offset, and the document is
/// not here. The run is its *name* where the server says where that is, which is
/// what a jump lands on and what gets marked once it has.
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
    /// All of the declaration, which is what a caret is inside of.
    pub whole: Span,
    pub depth: usize,
}

/// What a `SymbolKind` is called, in a word.
pub fn kind_name(kind: u32) -> &'static str {
    const NAMES: [&str; 26] = [
        "file", "module", "namespace", "package", "class", "method", "property", "field",
        "constructor", "enum", "interface", "fn", "var", "const", "string", "number", "bool",
        "array", "object", "key", "null", "member", "struct", "event", "operator", "type",
    ];
    (kind as usize).checked_sub(1).and_then(|i| NAMES.get(i)).copied().unwrap_or("symbol")
}

/// One thing a project declares, as `workspace/symbol` names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Declared {
    pub name: String,
    /// `SymbolKind`, as in [`Symbol`].
    pub kind: u32,
    /// What it is declared inside, as the server says it: a module, a class.
    pub container: String,
    pub loc: Loc,
}

/// One thing that could be typed here, as `textDocument/completion` reports it.
///
/// LSP-native coordinates, like [`Loc`] and [`Symbol`], and for the same
/// reason: the document is what turns a line and a UTF-16 column into an
/// offset, and the document is not here.
///
/// Everything a *list* needs and nothing more. The rest of a row is asked for
/// one at a time (`completionItem/resolve`): its import once it is accepted,
/// its documentation once the pick has rested on it. `detail` is the one line
/// servers already send with the row — a signature, a type — and it is drawn
/// beside the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// What the row says, and what most servers also mean to insert.
    pub label: String,
    /// What follows the name (`labelDetails.detail`): the arguments a function
    /// takes, or where an import would come from. Drawn after it, dim.
    pub suffix: String,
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
    /// What the server says it replaces (`textEdit`), when it named it: up to
    /// the caret, or past it to the end of a string or a word it writes whole.
    pub over: Option<Span>,
    /// Edits elsewhere in the file that go in with it: the `use` line an
    /// auto-import completion needs. Applied only when nothing has been typed
    /// over them — see `AppState::accept_completion`.
    pub extra: Vec<(Span, String)>,
    /// The server's pick: what the list opens on rather than the first row.
    pub preselect: bool,
    /// The server kept something back to work the rest of this row out from
    /// (`data`), so there may be an import to ask it for.
    pub resolvable: bool,
    /// Whether the row came with its documentation, which stays with the worker
    /// until somebody reads it.
    pub documented: bool,
    /// The characters that accept it when typed, where the row says.
    pub commits: Option<Vec<char>>,
    /// Whether there is more to pick from once it is in.
    pub goes_on: bool,
    /// Where this was in the list the server sent, which is how it is asked
    /// about again.
    pub index: usize,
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
    ///
    /// `version` is the text they were computed against, where that is known:
    /// against any other they land in the wrong places.
    Edit { path: PathBuf, version: Option<u64>, edits: Vec<(Span, String)> },
    /// A file to move. `rust-analyzer` answers a rename of a module with one
    /// of these, and a rename that changed every mention of the name but left
    /// the file called what it was is a rename that half happened.
    Moved { from: PathBuf, to: PathBuf },
    /// A file to make, and what is written in it: where code moved out of
    /// another file went. Never over one that is there.
    Create { path: PathBuf, edits: Vec<(Span, String)> },
    /// A file to delete. Carried rather than dropped so the editor can *say*
    /// what it is not doing: a server deletes none of the user's files.
    Delete(PathBuf),
}

/// Where an offer leaves the caret, in what one of its edits writes.
#[derive(Clone, Debug, PartialEq)]
pub struct Stop {
    pub path: PathBuf,
    /// The edit, by where it goes and what it writes.
    pub span: Span,
    pub text: String,
    /// The run of that to have selected, in characters.
    pub run: (usize, usize),
    /// It is a name nobody chose, to be given one.
    pub named: bool,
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
}

/// Every way what is called may be called, and which of them is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overloads {
    pub all: Vec<Signature>,
    pub shown: usize,
}

/// One thing the server would write into a line (`textDocument/inlayHint`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hint {
    pub line: usize,
    pub character: usize,
    pub label: String,
}

/// One name and what it is, as a scope [`crate::user::color_scheme::NAMED`]
/// lists: only the ones a grammar cannot tell from the spelling.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub line: usize,
    pub character: usize,
    pub length: usize,
    pub scope: &'static str,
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
    Named(Vec<Declared>),
    /// The files a language's own names are declared in, if any.
    Builtins(Vec<PathBuf>),
    /// What calls, is called by, makes up or is made from what was asked
    /// about, each where it does so.
    Related(Vec<Declared>),
    /// Where the link at the place asked about goes, as a uri.
    Link(String),
    /// What a file declares, in the order the server listed it — which is the
    /// order they appear in the file for every server worth using.
    Symbols(Vec<Symbol>),
    /// What could be typed here, in the order the server listed it, and
    /// whether it said the list is partial (`isIncomplete`) — which is the
    /// server saying "ask me again when they type more", and the only thing
    /// that makes a keystroke cost a round trip once a list is up.
    Completions {
        items: Vec<Completion>,
        incomplete: bool,
        /// What accepts a row that does not say for itself, if the list says.
        commits: Option<Vec<char>>,
    },
    /// A `WorkspaceEdit`: what to change, where, in the order the server said
    /// it. What a rename answers, and what a code action carrying an edit
    /// comes to.
    Edits(Vec<Fix>),
    /// The same from a code action that has a command to run after them, which
    /// must not start before the server has been told of the edits.
    EditsThen(Vec<Fix>),
    /// Edits after which there is a place to go on typing.
    EditsTo(Vec<Fix>, Stop),
    /// What else accepting a completion does to the file: its import.
    Resolved(Vec<(Span, String)>),
    /// What the server would write on the lines asked about, in order. Empty
    /// is an answer: nothing there is worth saying.
    Hints(Vec<Hint>),
    /// What the names on the lines asked about are, in order.
    Tokens(Vec<Token>),
    /// What could be done about the text here, in the order the server offered
    /// it. A row is run by its number in this list — see
    /// [`LspMessage::Invoke`].
    Actions(Vec<CodeAction>),
    /// The call the caret is inside and which argument it is at.
    Signature(Overloads),
    /// The run `prepareRename` says is the name here, and what it reads now:
    /// where the field goes and what it opens on.
    Naming { span: Span, placeholder: String },
    /// It was done, and there is nothing to show for it — a command the server
    /// ran on its own side. Not `Empty`, which is "asked and answered with
    /// nothing" and reads as a failure.
    Done,
    /// What a completion is, as markdown.
    Described(String),
    /// The ways a colour could be written, in the server's order.
    Spelled(Vec<String>),
    /// The runs of text that hold the places asked about, of all of them.
    Holding(Vec<Span>),
    /// The first and last line of each block, by the first, one for each.
    Blocks(Vec<(usize, usize)>),
    /// Each colour written in the file, in order.
    Colors(Vec<(Span, [u8; 4])>),
    /// The server dropped it because something changed under it.
    AskAgain,
    /// The server answered, and the answer was nothing.
    Empty,
    Failed(String),
}

/// What a hover offers to ask next about its word, in the order drawn.
pub const ASKED_NEXT: [Ask; 4] = [Ask::Definition, Ask::TypeDefinition, Ask::Implementation, Ask::References];

/// What a menu has a row for, if the server of the file answers it.
pub const IN_MENUS: [Ask; 16] = [
    Ask::Definition, Ask::Declaration, Ask::TypeDefinition, Ask::Implementation, Ask::References, Ask::Callers, Ask::Callees, Ask::Supertypes,
    Ask::Subtypes, Ask::Naming, Ask::Actions, Ask::Lenses, Ask::OrganizeImports, Ask::AddImports, Ask::FixAll, Ask::Format,
];

/// What is asked about a file, which is put only to the servers that say they
/// answer it where it has several.
pub const ASKABLE: [Ask; 31] = [
    Ask::Hover, Ask::Definition, Ask::Declaration, Ask::TypeDefinition, Ask::Implementation, Ask::References, Ask::Callers, Ask::Callees,
    Ask::Supertypes, Ask::Subtypes, Ask::Naming, Ask::Rename, Ask::Actions, Ask::Lenses, Ask::OrganizeImports, Ask::AddImports, Ask::FixAll,
    Ask::Format, Ask::Complete, Ask::Signature, Ask::Symbols, Ask::Named, Ask::Occurrences, Ask::Hints, Ask::Tokens, Ask::Typed, Ask::Link,
    Ask::Widen, Ask::Blocks, Ask::Colors, Ask::Spell,
];

/// What is asked of every server that can, and its answers put together.
pub const ASKED_OF_ALL: [Ask; 3] = [Ask::Hover, Ask::Complete, Ask::Actions];

/// What a server can be asked without anybody having asked for it by name, so
/// that a question it does not answer is never put. Read off what it says it
/// can do, and said again when that changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Abilities {
    /// The characters that open the completion list: `.` nearly everywhere,
    /// and `:` in Rust.
    pub complete: Vec<char>,
    /// And those that accept a row of it, where nothing nearer says.
    pub commit: Vec<char>,
    /// Those after which the call being typed says something else.
    pub signature: Vec<char>,
    /// Those it lays lines out after.
    pub typed: Vec<char>,
    /// Whether it wants to hear of a save before it happens, and whether it has
    /// changes of its own to make first.
    pub will_save: bool,
    pub before_save: bool,
    pub organize_imports: bool,
    pub fix_all: bool,
    pub widen: bool,
    pub blocks: bool,
    pub colors: bool,
    /// Which of [`ASKED_NEXT`] it answers.
    pub next: Vec<Ask>,
    /// Which of [`IN_MENUS`] it says it does not answer.
    pub declines: Vec<Ask>,
    /// Which of [`ASKABLE`] it says it does, which is what one of several
    /// is picked by.
    pub answers: Vec<Ask>,
    /// Whether it can be asked about files nobody has open.
    pub check: bool,
}

impl Abilities {
    /// What these servers can be asked between them.
    pub fn of_all<'a>(all: impl IntoIterator<Item = &'a Arc<Abilities>>) -> Option<Arc<Abilities>> {
        fn add<T: Copy + PartialEq>(to: &mut Vec<T>, more: &[T]) {
            let new: Vec<T> = more.iter().filter(|one| !to.contains(one)).copied().collect();
            to.extend(new);
        }
        all.into_iter().cloned().reduce(|a, b| {
            let mut both = Abilities::clone(&a);
            add(&mut both.complete, &b.complete);
            add(&mut both.commit, &b.commit);
            add(&mut both.signature, &b.signature);
            add(&mut both.typed, &b.typed);
            add(&mut both.next, &b.next);
            add(&mut both.answers, &b.answers);
            both.declines.retain(|kind| b.declines.contains(kind));
            both.will_save |= b.will_save;
            both.before_save |= b.before_save;
            both.organize_imports |= b.organize_imports;
            both.fix_all |= b.fix_all;
            both.widen |= b.widen;
            both.blocks |= b.blocks;
            both.colors |= b.colors;
            both.check |= b.check;
            Arc::new(both)
        })
    }
}

/// The project a file belongs to — the root that holds it, or `None`
/// for a file that is under no root at all.
pub type Root = Option<PathBuf>;

/// Which server a file talks to: which it is and the project, and neither alone.
///
/// Not the project alone, because two languages in one folder are two servers.
/// Not the language, because one server answers for several of them
/// ([`Registry::keys`]) — and keying by the language started one process per
/// language, each of which had never been told about the other's files.
/// And not the server alone, because two windows on two projects want two
/// servers of the same kind, each rooted where its own project is, or the
/// second project's imports resolve against the first one's.
///
/// The key travels with every message, and a document's are decided once — when
/// it is announced — so the file that was opened keeps talking to the server it
/// was opened on.
pub type Key = (ServerId, Root);

/// Whether a project is one of those the sidebar shows: in a folder there, or
/// what a folder there is a part of.
pub fn on_sidebar(root: &Path, folders: &[PathBuf]) -> bool {
    folders.iter().any(|folder| root.starts_with(folder) || folder.starts_with(root))
}

/// Which server, as [`Registry`] spells it: what there is to try, by name.
pub type ServerId = Arc<str>;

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
        to: Key,
        line: usize,
        character: usize,
        /// What this kind of question needs beyond the position. `None` for
        /// most of them.
        detail: Detail,
        /// How long this one may wait, where that is less than any other: a
        /// save does not hold a file back as long as a hover may take.
        patience: Option<Duration>,
    },
    /// Ask for the rest of a completion, by its place in the answer it came in:
    /// one just accepted, or one to be read about. Before the edit it makes is
    /// told of: what a server kept back is about the text it was asked about.
    Resolve {
        request: u64,
        kind: Ask,
        answer: u64,
        index: usize,
        path: PathBuf,
        to: Key,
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
        /// Only the command of an offer whose edit has been made.
        edited: bool,
        path: PathBuf,
        to: Key,
        /// As in [`LspMessage::Query`].
        patience: Option<Duration>,
    },
    DidOpen {
        to: Key,
        path: PathBuf,
        language: Language,
        version: u64,
        text: Rope,
    },
    DidChange {
        path: PathBuf,
        to: Key,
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
    Watched(Vec<(PathBuf, Touch)>),
    /// The user is back from another program, which may have changed anything:
    /// said to the servers that do not look for themselves.
    Returned,
    /// A server asked for has started, or why it has not. The number is the
    /// attempt's: one called off since is nobody's.
    Launched { key: Key, attempt: u64, outcome: Result<Box<Started>, LspStatus> },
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
    /// What a running server *pulls* (`workspace/configuration`) is answered
    /// from whatever is current, so that half reaches it at once. What it is
    /// started with starts it again, once the changing stops.
    Settings {
        config: Arc<crate::user::lsp::Lsp>,
        /// Which servers that comes to.
        registry: Arc<Registry>,
    },
    /// A file is about to be written, for the servers that want to know.
    WillSave { path: PathBuf, to: Key },
    DidSave {
        path: PathBuf,
        to: Key,
        /// What was saved, for a server that asks for it with the news.
        text: Rope,
    },
    DidClose {
        path: PathBuf,
        to: Key,
    },
    /// Restart, stop or read the log of a server.
    Server { op: ServerOp, to: Key },
    /// Stop these for their own files to be replaced, dropping `held` once the
    /// last of them has ended.
    Release { servers: Vec<Key>, held: Sender<()> },
    /// What the user picked in answer to a server's `showMessageRequest`, by
    /// title, or `None` when they dismissed it.
    Answer { asked: ServerQuestion, choice: Option<String> },
    /// Files about to move, each from and to: the servers whose project they
    /// are in are asked what else has to change, under `request`.
    Moving { request: u64, files: Vec<(PathBuf, PathBuf)> },
    /// And that they have.
    Moved(Vec<(PathBuf, PathBuf)>),
    /// The same for files about to go, gone, and made.
    Deleting { request: u64, paths: Vec<PathBuf> },
    Deleted(Vec<PathBuf>),
    Created(Vec<PathBuf>),
    /// Look through the project a file is in, past what no search goes into.
    Check { path: PathBuf, to: Key, skip: Vec<String> },
    Uncheck { to: Key },
    /// Whether the edits a server asked for (`workspace/applyEdit`) were made.
    Applied { asked: ServerQuestion, applied: bool },
    Shutdown,
    /// What a server said, by its key and its pid: one killed on purpose may
    /// still be talking after its replacement has started.
    Internal(Key, u32, Said),
}

/// What a server's reader hears that is the supervisor's to act on.
pub enum Said {
    /// It answered `initialize`: with what it can do, which is kept, or with
    /// why it will not start.
    Initialized(Result<Value, String>),
    /// What it can do has changed since: it announced something more, or took
    /// something back.
    Capable(Value),
    /// It said it is working on something, or has finished (`$/progress`).
    ///
    /// Which is the difference between a server that is thinking and one that
    /// is wedged: a cold rust-analyzer indexing looks exactly like one that
    /// has stopped answering, but for this.
    Busy,
    /// Its process ended, or is no use any more: why, and what it was at.
    Exited { why: String, over: Option<Asked> },
    /// The code actions it just offered, exactly as it wrote them. See
    /// [`Server::offered`].
    Offered(u64, Vec<Value>),
    /// The first half of a question in two: what is there, to ask about.
    Prepared { request: u64, kind: Ask, about: PathBuf, item: Value },
    /// The lenses of a file as it wrote them, some perhaps without the command
    /// that makes one worth listing.
    Lenses { request: u64, about: PathBuf, items: Vec<Value> },
    /// One of those, whole, or nothing where it would not say.
    Filled { request: u64, index: usize, item: Option<Value> },
    /// Vue's asks something of TypeScript's: under what, which command and with
    /// what.
    ForTypescript([Value; 3]),
    /// What TypeScript's said to that, or nothing.
    FromTypescript { id: Value, answer: Value },
    /// What the names in a whole file are, which is more than was asked for.
    Painted(Painted),
    /// And that it is not so any more.
    Repaint,
    /// An answer in a look through the project.
    Checked { run: u64, about: PathBuf, found: sweep::Found },
    /// An offer about to be run, whole.
    Unfolded { request: u64, about: PathBuf, answer: u64, index: usize, item: Value },
    /// The completions it just listed, as it wrote them. See
    /// [`Server::completed`].
    Completed(u64, String),
    /// The complaints it published about one file: parsed, and as it wrote
    /// them, which is what a `codeAction` request hands back.
    Published { path: PathBuf, version: Option<u64>, raw: Vec<Value>, items: Vec<Diagnostic> },
    /// The same from a server that was asked, about the version it was asked
    /// about.
    Pulled { path: PathBuf, version: u64, outcome: Pulled },
    /// What it said about every file may have changed: ask again.
    Repull,
    /// What a file lent to it says, or that it cannot be read, and the number
    /// of that read: one asked for again since is about an older file.
    Read { path: PathBuf, read: u64, text: Option<Rope> },
    /// What would be started in its place now.
    Looked(Basis),
    /// It asks for edits to be made, by the id its request waits under.
    Apply(Value, Vec<Fix>),
    /// It is asking what it has been configured with
    /// (`workspace/configuration`), and which sections it wants.
    ///
    /// Forwarded from the reader rather than answered there so that there is
    /// one copy of what the user said: the settings live with the supervisor
    /// and change while a server is running.
    Configure(Value, Vec<Option<String>>),
}

/// What the names in one whole file are, and what the answer after it is
/// written in terms of, for a server that says only what changed.
#[derive(Clone, Debug, PartialEq)]
pub struct Painted {
    path: PathBuf,
    version: u64,
    tokens: Vec<Token>,
    /// What the server calls this answer, and the numbers it was.
    id: Option<String>,
    numbers: Vec<u32>,
}

/// How a look through a project stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checking {
    Began,
    /// A compiler is at it, and what it finds is published as it does.
    Handed,
    Over(Ended),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// `missed` files it would not say anything about.
    Whole { missed: usize },
    Stopped,
    Failed(String),
}

/// What asking a server for a file's diagnostics came to.
pub enum Pulled {
    /// All of them, and the name of this answer for the next question.
    Full { id: Option<String>, raw: Vec<Value>, items: Vec<Diagnostic> },
    /// The same as the answer named in the question.
    Unchanged { id: Option<String> },
    /// None: `again` when something changed under the question.
    Refused { again: bool },
}

/// What became of a file on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    Created,
    Changed,
    Deleted,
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
    pub fn did_open(&self, to: Key, path: PathBuf, language: Language, version: u64, text: Rope) {
        let _ = self.tx.send(LspMessage::DidOpen {
            to,
            path,
            language,
            version,
            text,
        });
    }
    pub fn did_change(
        &self,
        path: PathBuf,
        to: Key,
        version: u64,
        text: Rope,
        changes: Option<Vec<Change>>,
    ) {
        let _ = self.tx.send(LspMessage::DidChange {
            path,
            to,
            version,
            text,
            changes,
        });
    }
    /// What changed on disk under the folders the editor is watching.
    pub fn watched(&self, paths: Vec<(PathBuf, Touch)>) {
        if !paths.is_empty() {
            let _ = self.tx.send(LspMessage::Watched(paths));
        }
    }
    /// The user is back in the editor.
    pub fn returned(&self) {
        let _ = self.tx.send(LspMessage::Returned);
    }
    /// Nobody is waiting for this answer any more.
    pub fn cancel(&self, request: u64) {
        let _ = self.tx.send(LspMessage::Cancel(request));
    }
    pub fn settings(&self, config: Arc<crate::user::lsp::Lsp>, registry: Arc<Registry>) {
        let _ = self.tx.send(LspMessage::Settings { config, registry });
    }
    pub fn did_save(&self, path: PathBuf, to: Key, text: Rope) {
        let _ = self.tx.send(LspMessage::DidSave { path, to, text });
    }
    pub fn did_close(&self, path: PathBuf, to: Key) {
        let _ = self.tx.send(LspMessage::DidClose { path, to });
    }
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    pub fn query(
        &self,
        request: u64,
        kind: Ask,
        path: PathBuf,
        to: Key,
        line: usize,
        character: usize,
        detail: Detail,
        patience: Option<Duration>,
    ) {
        let _ = self.tx.send(LspMessage::Query {
            request,
            kind,
            path,
            to,
            line,
            character,
            detail,
            patience,
        });
    }
    /// Ask for the rest of the completion at `index` of the answer to
    /// `answer`.
    pub fn resolve(&self, request: u64, kind: Ask, answer: u64, index: usize, path: PathBuf, to: Key) {
        let _ = self.tx.send(LspMessage::Resolve { request, kind, answer, index, path, to });
    }
    pub fn will_save(&self, path: PathBuf, to: Key) {
        let _ = self.tx.send(LspMessage::WillSave { path, to });
    }
    /// Run the code action at `index` of the answer to `answer`.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    pub fn invoke(
        &self,
        request: u64,
        answer: u64,
        index: usize,
        edited: bool,
        path: PathBuf,
        to: Key,
        patience: Option<Duration>,
    ) {
        let _ = self.tx.send(LspMessage::Invoke {
            request,
            answer,
            index,
            edited,
            path,
            to,
            patience,
        });
    }
    pub fn server(&self, op: ServerOp, to: Key) {
        let _ = self.tx.send(LspMessage::Server { op, to });
    }
    /// Stop these servers and wait for them to be gone: Windows replaces no
    /// program that is running. Not for the UI thread.
    pub fn release(&self, servers: Vec<Key>) {
        let (held, gone) = crossbeam_channel::bounded(1);
        let _ = self.tx.send(LspMessage::Release { servers, held });
        // Nothing is ever sent: it ends when whoever has the other end lets go.
        let _ = gone.recv();
    }
    pub fn answer(&self, asked: ServerQuestion, choice: Option<String>) {
        let _ = self.tx.send(LspMessage::Answer { asked, choice });
    }
    /// Files are about to move; what a server wants changed comes back as a
    /// reply to `request`, one from each that has something to say.
    pub fn moving(&self, request: u64, files: Vec<(PathBuf, PathBuf)>) {
        let _ = self.tx.send(LspMessage::Moving { request, files });
    }
    pub fn deleting(&self, request: u64, paths: Vec<PathBuf>) {
        let _ = self.tx.send(LspMessage::Deleting { request, paths });
    }
    pub fn deleted(&self, paths: Vec<PathBuf>) {
        let _ = self.tx.send(LspMessage::Deleted(paths));
    }
    pub fn check(&self, path: PathBuf, to: Key, skip: Vec<String>) {
        let _ = self.tx.send(LspMessage::Check { path, to, skip });
    }
    pub fn uncheck(&self, to: Key) {
        let _ = self.tx.send(LspMessage::Uncheck { to });
    }
    pub fn created(&self, paths: Vec<PathBuf>) {
        let _ = self.tx.send(LspMessage::Created(paths));
    }
    pub fn moved(&self, files: Vec<(PathBuf, PathBuf)>) {
        let _ = self.tx.send(LspMessage::Moved(files));
    }
    pub fn applied(&self, asked: ServerQuestion, applied: bool) {
        let _ = self.tx.send(LspMessage::Applied { asked, applied });
    }
    pub fn shutdown(&self) {
        let _ = self.tx.send(LspMessage::Shutdown);
    }
}

pub fn spawn(actions: Sender<Action>) -> LspHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    let self_tx = tx.clone();
    let registry = Arc::default();
    crate::workers::start("lsp-supervisor", move || run(rx, self_tx, actions, registry));
    LspHandle { tx }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::document::Channel;
    use serde_json::json;
    use std::collections::HashMap;
    use std::path::Path;
    use std::process::Command;
    use std::sync::Mutex;
    use std::time::Duration;

    /// The stand-in of a project.
    fn to(root: Root) -> Key {
        ("stand-in".into(), root)
    }

    /// What `lsp.json` says for a stand-in to be a language's one server.
    fn said(language: Language, name: &str, args: &[&str]) -> crate::user::lsp::Lsp {
        let args = args.iter().map(|arg| arg.to_string()).collect();
        let server = crate::user::lsp::Server { command: "python3".into(), args, ..Default::default() };
        let mut config = crate::user::lsp::Lsp { chosen: [(language.lsp_id().to_string(), vec![name.to_string()])].into(), ..Default::default() };
        config.servers.insert(name.to_string(), server);
        config
    }

    fn tell(handle: &LspHandle, config: crate::user::lsp::Lsp) {
        let registry = Registry::of(&config);
        handle.settings(Arc::new(config), Arc::new(registry));
    }

    /// The worker, with a stand-in for a language.
    fn spawn_with(actions: Sender<Action>, language: Language, args: &[&str]) -> LspHandle {
        let handle = spawn(actions);
        tell(&handle, said(language, "stand-in", args));
        handle
    }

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
        let key: Key = ("test-server".into(), None);
        let plumbing = |pid| {
            let (supervisor, heard) = crossbeam_channel::unbounded::<LspMessage>();
            let (actions, actions_rx) = crossbeam_channel::unbounded::<Action>();
            let (writer, writer_rx) = crossbeam_channel::unbounded::<String>();
            let ears = Ears {
                command: "server".into(),
                key: key.clone(),
                pid,
                supervisor,
                actions,
                writer: Writer(writer),
                logs: Logs::default(),
                pending: Arc::new(Mutex::new(HashMap::new())),
                at_work: AtWork::default(),
                heard: Arc::default(),
                starved: crossbeam_channel::bounded(0).1,
            };
            (ears, heard, actions_rx, writer_rx)
        };

        // Sixty-four megabytes is far past anything asked for here; a
        // petabyte is a server that has lost its place in its own stream.
        let (ears, heard, _a, _w) = plumbing(0);
        read_loop(std::io::Cursor::new(b"Content-Length: 1125899906842624\r\n\r\n".to_vec()), ears);
        let said = heard.try_iter().find_map(|msg| match msg {
            LspMessage::Internal(_, _, Said::Exited { why, .. }) => Some(why),
            _ => None,
        });
        let said = said.expect("the reader gave up on it");
        assert!(said.contains("past what this reads"), "{said}");

        // And a message of an ordinary size is read and handed on: the reply
        // to a request that is in the map comes back as that request's answer.
        let (ears, heard, actions_rx, _w) = plumbing(0);
        let owed = Owed { request: 99, kind: Ask::Hover, about: PathBuf::from("/tmp/x.rs"), version: 0, detail: Detail::None, task: None };
        ears.pending.lock().unwrap().insert(7, owed);
        let body = json!({ "jsonrpc": "2.0", "id": 7, "result": { "contents": "the word" } })
            .to_string();
        let msg = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        read_loop(std::io::Cursor::new(msg.into_bytes()), ears);
        let answer = actions_rx.try_iter().find_map(|action| match action {
            Action::LspReply { request, reply } => Some((request, reply)),
            _ => None,
        });
        let (request, reply) = answer.expect("the hover was answered");
        assert_eq!(request, 99);
        assert!(matches!(&reply, LspReply::Hover(text) if text == "the word"), "{reply:?}");
        // Refused, its row says so rather than that it is done.
        let (ears, _heard, actions_rx, _w) = plumbing(0);
        let since = std::time::Instant::now().checked_sub(crate::state::progress::DELAY).unwrap();
        let task = crate::state::progress::Work::new("a hover").start(&ears.actions);
        let owed = Owed { request: 99, kind: Ask::Hover, about: PathBuf::from("/tmp/x.rs"), version: 0, detail: Detail::None, task: Some(task) };
        ears.pending.lock().unwrap().insert(7, owed);
        let body = json!({ "jsonrpc": "2.0", "id": 7, "error": { "code": -32603, "message": "no such project" } }).to_string();
        read_loop(std::io::Cursor::new(format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()), ears);
        let mut tasks = crate::state::progress::Tasks::default();
        for action in actions_rx.try_iter() {
            match action {
                Action::Task { id, step: crate::state::progress::Step::Started { work, .. } } => {
                    tasks.apply(id, crate::state::progress::Step::Started { work, since }, crate::user::settings::Background::Slow);
                }
                Action::Task { id, step } => {
                    tasks.apply(id, step, crate::user::settings::Background::Slow);
                }
                _ => {}
            }
        }
        let ended = tasks.finished(crate::user::settings::Background::Slow).next().and_then(|task| task.ended.clone());
        assert!(matches!(&ended, Some(crate::state::progress::Ended::Failed(why)) if why.contains("no such project")), "{ended:?}");

        // The reader ran off the end of the pipe, which is a server that
        // closed its stdout — said once, and not as a failure of the message.
        assert!(heard.try_iter().count() >= 1);

        // One ended for want of memory says that, not its last words.
        let (mut ears, heard, _a, _w) = plumbing(0);
        let (settled, starved) = crossbeam_channel::bounded::<Starved>(1);
        settled.send(Box::new(|| true)).unwrap();
        ears.starved = starved;
        read_loop(std::io::empty(), ears);
        let said = heard.try_iter().find_map(|msg| match msg {
            LspMessage::Internal(_, _, Said::Exited { why, .. }) => Some(why),
            _ => None,
        });
        assert!(said.is_some_and(|why| why.contains("server_memory_percent")));

        // One with nothing to choose is something said, and answered at once.
        let (mut ears, _heard, actions_rx, _w) = plumbing(41);
        let (written, answered) = crossbeam_channel::unbounded();
        ears.writer = Writer(written);
        let body = json!({ "jsonrpc": "2.0", "id": "q0", "method": "window/showMessageRequest", "params": { "type": 1, "message": "No toolchain" } }).to_string();
        let msg = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        read_loop(std::io::Cursor::new(msg.into_bytes()), ears);
        assert!(actions_rx.try_iter().any(|action| matches!(action, Action::LspSaid { text, .. } if text.contains("No toolchain"))));
        assert!(answered.try_iter().any(|said| said.contains("\"q0\"")));

        // A question for the user goes to the state with the process that
        // asked it, which is the only one its answer may go back to.
        let (ears, _heard, actions_rx, _w) = plumbing(41);
        let body = json!({ "jsonrpc": "2.0", "id": "q1", "method": "window/showMessageRequest",
            "params": { "type": 3, "message": "Reload?", "actions": [{ "title": "Reload" }] } })
            .to_string();
        let msg = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        read_loop(std::io::Cursor::new(msg.into_bytes()), ears);
        let asked = actions_rx.try_iter().find_map(|action| match action {
            Action::LspQuestion { asked, message, choices } => Some((asked, message, choices)),
            _ => None,
        });
        let (asked, message, choices) = asked.expect("the question was passed on");
        assert_eq!((asked.pid, asked.id, message, choices), (41, json!("q1"), "Reload?".into(), vec!["Reload".to_string()]));
    }

    /// One install of a shared server is every language's that it answers.
    #[test]
    fn an_install_is_every_language_the_server_answers_for() {
        let plan = install_plans(Language::JavaScript, &Default::default()).into_iter().next().expect("installable");
        let languages = plan.languages();
        for language in [Language::JavaScript, Language::TypeScript, Language::Tsx] {
            assert!(languages.contains(&language), "{language:?}");
        }
        assert!(!languages.contains(&Language::Rust));
    }

    #[test]
    fn a_log_keeps_whole_characters_and_starts_at_a_line() {
        let mut tail = Vec::new();
        let word = "héllo\n".as_bytes();
        // The é split across two reads.
        keep_tail(&mut tail, &word[..2], 8);
        keep_tail(&mut tail, &word[2..], 8);
        assert_eq!(String::from_utf8_lossy(&tail), "héllo\n");
        keep_tail(&mut tail, b"one\ntwo\nthree\n", 8);
        let kept = String::from_utf8_lossy(&tail).into_owned();
        assert!(kept.len() <= 16 && kept.ends_with("three\n"), "{kept}");
        assert!(kept.starts_with("two") || kept.starts_with("three"), "{kept}");
    }

    #[test]
    fn a_server_hears_only_of_changes_in_its_own_project() {
        let root = Path::new("/work/one");
        assert!(watches(Some(root), Path::new("/work/one/src/lib.rs")));
        assert!(!watches(Some(root), Path::new("/work/two/src/lib.rs")));
        // A prefix of the name is not the folder.
        assert!(!watches(Some(root), Path::new("/work/one-more/x.rs")));
        assert!(watches(None, Path::new("/anywhere/x.rs")));
    }

    #[test]
    fn the_languages_one_server_answers_for_share_it() {
        let registry = Registry::default();
        let id = |language| registry.key(language, None).map(|(id, _)| id);
        let js = id(Language::JavaScript).expect("a server for JavaScript");
        assert_eq!(id(Language::TypeScript).as_ref(), Some(&js));
        assert_eq!(id(Language::Tsx).as_ref(), Some(&js));
        assert_ne!(id(Language::Rust), Some(js.clone()));
        // And the fan-out is the same relation read backwards: a status is
        // about the server, and it is filed against every language it answers
        // for.
        let shared: Vec<Language> = registry.languages(&js).collect();
        assert!(shared.contains(&Language::JavaScript));
        assert!(shared.contains(&Language::TypeScript));
        assert!(shared.contains(&Language::Tsx));
        assert!(!shared.contains(&Language::Rust));
        // A language nobody has a server for has no key at all, and so cannot
        // collide with one that has.
        assert_eq!(id(Language::PlainText), None);
        assert_eq!(registry.languages(&"".into()).count(), 0);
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

    /// One that says which text it takes says there whether it wants saves.
    #[test]
    fn a_server_hears_of_saves_unless_it_left_them_out() {
        for caps in [Value::Null, json!({}), json!({ "textDocumentSync": 1 }), json!({ "textDocumentSync": { "save": true } }), json!({ "textDocumentSync": { "save": {} } })] {
            assert!(hears_of_saves(&caps), "{caps}");
        }
        for caps in [json!({ "textDocumentSync": { "change": 2 } }), json!({ "textDocumentSync": { "save": false } })] {
            assert!(!hears_of_saves(&caps), "{caps}");
        }
    }

    /// A row of a list that is never answered is left out of it, and a list
    /// nobody waits for has none of its questions left at the server.
    #[test]
    fn a_list_does_not_wait_for_a_row_that_never_comes() {
        const STUCK: &str = r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': {'openClose': True, 'change': 2}, 'codeLensProvider': {'resolveProvider': True},
            'executeCommandProvider': {'commands': ['go']}}}})
    elif method == 'textDocument/didOpen':
        uri = params['textDocument']['uri']
    elif method == 'textDocument/codeLens':
        send({'id': id, 'result': [{'range': ranged(5, 0, 1), 'data': 1}, {'range': ranged(6, 0, 1), 'data': 2}]})
    elif method == 'codeLens/resolve':
        if params['data'] == 1: send({'id': id, 'result': dict(params, command={'title': 'run', 'command': 'go'})})
        else: send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': uri, 'diagnostics': [{'range': ranged(0, 0, 1), 'message': 'held %d' % id}]}})
    elif method in ('$/cancelRequest', 'textDocument/didSave'):
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': uri, 'diagnostics': [{'range': ranged(0, 0, 1), 'message': '%s %s' % (method, params.get('id'))}]}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let body = answering(STUCK);
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-stuck", &body) else { return };
        handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("a\n"));
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        let ask = |request| handle.query(request, Ask::Lenses, path.clone(), to(None), 0, 0, Detail::None, None);
        let said = |start: &str| match wait(10_000, &|a| matches!(a, Action::Diagnostics { items, .. } if items.iter().any(|item| item.message.starts_with(start)))) {
            Some(Action::Diagnostics { items, .. }) => items[0].message.clone(),
            _ => panic!("never said: {start}"),
        };
        ask(1);
        let held = said("held ");
        handle.did_save(path.clone(), to(None), Rope::from_str("a\n"));
        handle.cancel(1);
        assert_eq!(said("$/cancelRequest").rsplit(' ').next(), held.rsplit(' ').next(), "called off, and no word of the save before it");

        let script = path.with_file_name("server.py").display().to_string();
        tell(&handle, crate::user::lsp::Lsp { answer_timeout_ms: 300, ..super::tests::said(Language::Html, "stand-in", &[&script]) });
        ask(2);
        let answer = wait(10_000, &|a| matches!(a, Action::LspReply { request: 2, .. }));
        let Some(Action::LspReply { reply: LspReply::Actions(lenses), .. }) = answer else { panic!("no list") };
        assert_eq!(lenses.iter().map(|lens| lens.title.as_str()).collect::<Vec<_>>(), ["run"]);
        handle.shutdown();
    }

    /// What a hover offers to ask next is what the server says it answers.
    #[test]
    fn only_what_a_server_declares_is_asked_next() {
        let next = |caps: Value| parse::abilities_of(&caps).next;
        assert_eq!(next(json!({ "hoverProvider": true })), []);
        assert_eq!(next(json!({ "definitionProvider": true, "typeDefinitionProvider": false, "referencesProvider": {} })), [Ask::Definition, Ask::References]);
    }

    /// A menu leaves out what a server says no to, or never says yes to where
    /// too few do for silence to mean anything else.
    #[test]
    fn a_menu_knows_what_a_server_does_not_answer() {
        let declines = |caps: Value| parse::abilities_of(&caps).declines;
        let said = declines(json!({
            "referencesProvider": false, "renameProvider": { "prepareProvider": false }, "codeActionProvider": { "codeActionKinds": ["source.fixAll"] },
        }));
        for kind in [Ask::References, Ask::Callers, Ask::Lenses, Ask::OrganizeImports] {
            assert!(said.contains(&kind), "{kind:?}");
        }
        for kind in [Ask::Definition, Ask::Naming, Ask::Actions, Ask::FixAll] {
            assert!(!said.contains(&kind), "{kind:?}");
        }
    }

    /// An offer that is only a command of some other editor's is left out; one
    /// that does something besides is not.
    #[test]
    fn an_offer_nobody_here_can_run_is_not_made() {
        let caps = json!({ "executeCommandProvider": { "commands": ["ours"] } });
        let offers = json!([
            { "title": "bare", "command": "json.sort" },
            { "title": "theirs", "command": { "title": "", "command": "json.sort" } },
            { "title": "ours", "command": { "title": "", "command": "ours" } },
            { "title": "edits", "edit": { "changes": {} }, "command": { "title": "", "command": "json.sort" } },
            { "title": "later", "data": 1, "command": { "title": "", "command": "json.sort" } },
            { "title": "resolved" },
        ]);
        let (rows, raw) = parse_code_actions(&offers, &caps);
        assert_eq!(rows.iter().map(|row| row.title.as_str()).collect::<Vec<_>>(), ["ours", "edits", "later", "resolved"]);
        assert_eq!(raw.len(), rows.len());
    }

    /// Uses are read a file at a time, as they come down it.
    #[test]
    fn uses_are_listed_a_file_at_a_time() {
        let at = |path: &str, line| Loc { path: PathBuf::from(path), line, character: 4 };
        let places = by_file(vec![at("/b", 2), at("/b", 1), at("/a", 9), at("/a", 3), at("/b", 0)]);
        assert_eq!(places, [at("/b", 0), at("/b", 1), at("/b", 2), at("/a", 3), at("/a", 9)]);
    }

    /// What a rename opens on is the server's to refuse, and the editor's to
    /// decide only where the server cannot be asked or says so.
    #[test]
    fn a_name_is_refused_by_a_server_and_not_by_one_that_cannot_be_asked() {
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for (n, (provider, result, refused)) in [
            ("True", "None", false),
            ("False", "None", true),
            ("{'prepareProvider': True}", "None", true),
            ("{'prepareProvider': True}", "{'defaultBehavior': True}", false),
        ]
        .into_iter()
        .enumerate()
        {
            let body = answering(&format!(
                r#"
    if method == 'initialize':
        send({{'id': id, 'result': {{'capabilities': {{'textDocumentSync': 2, 'renameProvider': {provider}}}}}}})
    elif id is not None:
        send({{'id': id, 'result': {result} if method == 'textDocument/prepareRename' else None}})
"#
            ));
            let name = format!("murci-lsp-naming-{n}");
            let Some((handle, path, wait)) = stand_in(Language::Html, &name, &body) else { return };
            handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("name\n"));
            handle.query(1, Ask::Naming, path, to(None), 0, 0, Detail::None, None);
            let answer = wait(10_000, &|a| matches!(a, Action::LspReply { request: 1, .. }));
            let Some(Action::LspReply { reply, .. }) = answer else { panic!("no answer to {n}") };
            assert_eq!(matches!(reply, LspReply::Failed(_)), refused, "{n}: {reply:?}");
            assert_eq!(matches!(reply, LspReply::Empty), !refused, "{n}: {reply:?}");
            handle.shutdown();
        }
    }

    #[test]
    fn a_question_it_never_heard_of_is_not_answered_in_the_protocols_words() {
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let body = answering(
            r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {}}})
    elif method == 'textDocument/declaration' and 'asked' in globals():
        send({'id': id, 'result': None})
    elif id is not None:
        asked = True
        send({'id': id, 'error': {'code': -32601, 'message': 'Unhandled method ' + method}})
"#,
        );
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-unheard-of", &body) else { return };
        handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("name\n"));
        // Nor listed as work that went wrong: it is a question less to ask.
        let ended = std::cell::Cell::new(false);
        let refused = |request: u64, kind: Ask| {
            let answer = wait(10_000, &|a| {
                ended.set(ended.get() || matches!(a, Action::Task { step: crate::state::progress::Step::Finished(Some(_)), .. }));
                matches!(a, Action::LspReply { request: of, .. } if *of == request)
            });
            let Some(Action::LspReply { reply: LspReply::Failed(why), .. }) = answer else { panic!("{request} is not refused") };
            assert!(why.ends_with(&format!("does not answer {}", kind.label())), "{why}");
        };
        // Held while it starts, of a server that never said it has them.
        handle.query(1, Ask::Hints, path.clone(), to(None), 0, 0, Detail::None, None);
        handle.query(2, Ask::Declaration, path.clone(), to(None), 0, 0, Detail::None, None);
        refused(1, Ask::Hints);
        refused(2, Ask::Declaration);
        // Known by now: the stand-in would answer it a second time.
        handle.query(3, Ask::Declaration, path, to(None), 0, 0, Detail::None, None);
        refused(3, Ask::Declaration);
        assert!(!ended.get());
        handle.shutdown();
    }

    /// Told that nothing changed, what was said is said again: the marks have
    /// moved with the text since, and one whose words were cut has none.
    #[test]
    fn complaints_that_are_unchanged_are_put_back_where_they_were() {
        const SAME: &str = r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'diagnosticProvider': {}}}})
    elif method == 'textDocument/diagnostic':
        if params.get('previousResultId') == 'one':
            send({'id': id, 'result': {'kind': 'unchanged', 'resultId': 'one'}})
        else:
            send({'id': id, 'result': {'kind': 'full', 'resultId': 'one', 'items': [{'range': ranged(0, 2, 3), 'message': 'here'}]}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let body = answering(SAME);
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-unchanged", &body) else { return };
        handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("a b\n"));
        let said = |of: u64| {
            let answer = wait(10_000, &|a| matches!(a, Action::Diagnostics { version: Some(version), .. } if *version == of));
            let Some(Action::Diagnostics { items, .. }) = answer else { panic!("nothing about {of}") };
            items.iter().map(|item| (item.start_u16, item.end_u16, item.message.clone())).collect::<Vec<_>>()
        };
        assert_eq!(said(1), [(2, 3, "here".to_string())]);
        handle.did_change(path.clone(), to(None), 2, Rope::from_str("a b\n"), None);
        assert_eq!(said(2), [(2, 3, "here".to_string())]);
        handle.shutdown();
    }

    /// A stand-in's script that answers with `body`, after what every one of
    /// them starts with.
    fn answering(body: &str) -> String {
        let (before, _) = NOSY_SERVER.split_once("    if method == 'initialize':").expect("the loop");
        format!("{before}{}", body.trim_start_matches('\n'))
    }

    /// A save made while a server starts is news of a text it has not been
    /// told of yet; and a field written out empty is one that is not there.
    #[test]
    fn a_save_before_a_server_is_up_and_an_offer_with_nothing_in_it() {
        const LATE: &str = r#"
    if method == 'initialize':
        import time; time.sleep(0.5); seen = []
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'codeActionProvider': {'resolveProvider': True}}}})
    elif method in ('textDocument/didOpen', 'textDocument/didChange', 'textDocument/didSave'):
        seen.append(method.split('/')[1])
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': params['textDocument']['uri'], 'diagnostics': [{'range': ranged(0, 0, 1), 'message': ' '.join(seen)}]}})
    elif method == 'textDocument/codeAction':
        send({'id': id, 'result': [{'title': 'fix', 'edit': None, 'command': None, 'data': params['textDocument']['uri']}]})
    elif method == 'codeAction/resolve':
        send({'id': id, 'result': dict(params, edit={'changes': {params['data']: [{'range': ranged(0, 0, 1), 'newText': 'b'}]}})})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let body = answering(LATE);
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-saved-early", &body) else { return };
        let save = || handle.did_save(path.clone(), to(None), Rope::from_str("ab\n"));
        handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("a\n"));
        handle.did_change(path.clone(), to(None), 2, Rope::from_str("ab\n"), None);
        save();
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        save();
        let saved = wait(10_000, &|a| matches!(a, Action::Diagnostics { items, .. } if items.iter().any(|item| item.message.contains("didSave"))));
        let Some(Action::Diagnostics { items, .. }) = saved else { panic!("no word of the save") };
        assert_eq!(items[0].message, "didOpen didChange didSave");

        handle.query(1, Ask::Actions, path.clone(), to(None), 0, 0, Detail::Run(Span::default()), None);
        assert!(matches!(wait(10_000, &|a| matches!(a, Action::LspReply { request: 1, .. })), Some(Action::LspReply { reply: LspReply::Actions(_), .. })));
        handle.invoke(2, 1, 0, false, path.clone(), to(None), None);
        let made = wait(10_000, &|a| matches!(a, Action::LspReply { request: 2, .. }));
        assert!(matches!(made, Some(Action::LspReply { reply: LspReply::Edits(_), .. })), "worked out, and no command after it");
        handle.shutdown();
    }

    /// A report says what has changed: the rest is as it was last said.
    #[test]
    fn a_report_leaves_what_it_does_not_say() {
        let mut progress = Progress::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut tasks = crate::state::progress::Tasks::default();
        let mut hear = |value: Value| {
            // Past what a row says at once.
            std::thread::sleep(PROGRESS_EVERY);
            let open = |title: &str, stops: bool| {
                assert!(!stops);
                crate::state::progress::Work::new(title).start(&tx)
            };
            assert!(progress.take(&json!({ "token": 1, "value": value }), open));
            for action in rx.try_iter() {
                let Action::Task { id, step } = action else { panic!("not about a task") };
                tasks.apply(id, step, crate::user::settings::Background::Slow);
            }
            let later = std::time::Instant::now() + crate::state::progress::DELAY;
            let row = |task: &crate::state::progress::Task| (task.work.what.clone(), task.detail.clone(), task.fraction());
            tasks.running(later, crate::user::settings::Background::Slow).map(row).next()
        };
        let row = |detail: &str, far| Some(("Indexing".to_string(), detail.to_string(), Some(far)));
        hear(json!({ "kind": "begin", "title": "Indexing", "message": "core", "percentage": 5 }));
        assert_eq!(hear(json!({ "kind": "report", "percentage": 9 })), row("core", 0.09));
        assert_eq!(hear(json!({ "kind": "report", "message": "std" })), row("std", 0.09));
        assert_eq!(hear(json!({ "kind": "end" })), None);
    }

    /// An argument documented with nothing is one the signature speaks for.
    #[test]
    fn an_argument_with_nothing_said_about_it_leaves_the_signature_to_speak() {
        let signature = parse_signature(&json!({ "signatures": [{
            "label": "f(a)",
            "documentation": "What it does.",
            "parameters": [{ "label": "a", "documentation": { "kind": "markdown", "value": "" } }],
        }], "activeParameter": 0 }));
        assert_eq!(signature.map(|said| said.all[said.shown].doc.clone()).as_deref(), Some("What it does."));
    }

    /// One that lays out files says so of a selection, rather than that it
    /// lays out nothing.
    #[test]
    fn a_selection_is_refused_for_what_it_is() {
        let run = Span { line: 0, character: 0, end_line: 1, end_character: 0 };
        let layout = Detail::Layout { width: 4, spaces: true, final_newline: true, run: Some(run) };
        let said = |caps: Value| supervisor::refusal("taplo", &caps, Ask::Format, &layout);
        assert_eq!(said(json!({ "documentFormattingProvider": true })), "taplo lays out whole files, not a selection");
        assert_eq!(said(json!({ "documentFormattingProvider": false })), "taplo does not answer formatting");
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
        let edit = |version| Fix::Edit {
            path: PathBuf::from("/tmp/one.rs"),
            version,
            edits: vec![(
                Span { line: 2, character: 4, end_line: 2, end_character: 7 },
                "new".to_string(),
            )],
        };
        assert_eq!(parse_workspace_edit(&older), vec![edit(None)]);
        assert_eq!(
            parse_workspace_edit(&newer),
            vec![
                edit(Some(3)),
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
        let (from, to) = found.all[0].active.expect("an argument");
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
            found.all[0].active,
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
        // A caret in the body is in it, off the name as it is.
        assert_eq!((symbol_at(&out, (2, 25)), symbol_at(&out, (0, 1)), symbol_at(&out, (5, 0))), (Some(1), Some(0), None));

        // One that lists by name is put in the order of the file.
        let named = |name: &str, line| json!({ "name": name, "kind": 12, "range": range(line, 0, 9), "selectionRange": range(line, 3, 7) });
        let sorted = parse_symbols(&json!([named("a", 7), named("b", 2)]));
        assert_eq!(sorted.iter().map(|symbol| symbol.name.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(out[1].end_character, 11);

        // The older shape: no children, and the place is inside a `location`.
        let flat = json!([{
            "name": "main", "kind": 12,
            "location": { "uri": "file:///x.rs", "range": range(9, 3, 7) },
        }]);
        let out = parse_symbols(&flat);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].name.as_str(), out[0].line, out[0].depth), ("main", 9, 0));

        let inside = |name: &str, from: usize, to: usize| {
            let range = json!({ "start": { "line": from, "character": 0 }, "end": { "line": to, "character": 1 } });
            json!({ "name": name, "kind": 12, "location": { "uri": "file:///x.sh", "range": range } })
        };
        let out = parse_symbols(&json!([inside("greet", 2, 6), inside("who", 3, 3), inside("inner", 4, 5), inside("deep", 5, 5), inside("other", 7, 7)]));
        let depths: Vec<_> = out.iter().map(|symbol| (symbol.name.as_str(), symbol.depth)).collect();
        assert_eq!(depths, [("greet", 0), ("who", 1), ("inner", 1), ("deep", 2), ("other", 0)]);

        // One that writes out what it leaves empty.
        let empty = json!([{ "name": "main", "kind": 12, "selectionRange": null, "range": range(9, 3, 7) }]);
        assert_eq!(parse_symbols(&empty)[0].line, 9);

        // Anything else is no symbols rather than a panic.
        assert!(parse_symbols(&Value::Null).is_empty());
    }

    /// Every way of spoiling one value of an answer: what is read of it may be
    /// nothing, and is never the end of the thread that read it.
    #[test]
    fn a_spoiled_answer_is_read_without_harm() {
        fn spots(value: &Value, at: String, out: &mut Vec<String>) {
            match value {
                Value::Object(fields) => fields.iter().for_each(|(name, inner)| spots(inner, format!("{at}/{}", name.replace('/', "~1")), out)),
                Value::Array(items) => items.iter().enumerate().for_each(|(index, inner)| spots(inner, format!("{at}/{index}"), out)),
                _ => {}
            }
            out.push(at);
        }
        let range = json!({ "start": { "line": 1, "character": 2 }, "end": { "line": 1, "character": 4 } });
        let uri = "file:///p/a.rs";
        let edit = json!({ "range": range, "newText": "a${1:b}\n$0", "insertTextFormat": 2 });
        let answers = [
            json!({ "contents": { "kind": "markdown", "value": "x" }, "range": range }),
            json!([{ "uri": uri, "range": range }, { "targetUri": uri, "targetRange": range, "targetSelectionRange": range }]),
            json!({ "isIncomplete": true, "itemDefaults": { "commitCharacters": ["."] }, "items": [{
                "label": "a", "kind": 3, "labelDetails": { "detail": "b" }, "textEdit": { "newText": "a", "insert": range, "replace": range },
                "additionalTextEdits": [edit], "tags": [1], "command": { "command": "x" }, "documentation": "d",
            }] }),
            json!({ "signatures": [{ "label": "f(aé, b)", "parameters": [{ "label": [2, 4] }, { "label": "b" }], "activeParameter": 1 }], "activeSignature": 0, "activeParameter": 1 }),
            json!([{ "name": "a", "kind": 5, "range": range, "selectionRange": range, "children": [{ "name": "b", "kind": 6, "range": range, "selectionRange": range }] }]),
            json!([{ "name": "a", "kind": 5, "location": { "uri": uri, "range": range }, "containerName": "c" }]),
            json!([{ "from": { "name": "a", "kind": 5, "uri": uri, "range": range, "selectionRange": range }, "fromRanges": [range] }]),
            json!([{ "title": "a", "kind": "quickfix", "command": { "command": "x", "arguments": [] }, "disabled": { "reason": "r" }, "edit": { "changes": { uri: [edit] } } }]),
            json!({ "edit": { "documentChanges": [{ "textDocument": { "uri": uri, "version": 1 }, "edits": [edit] }, { "kind": "rename", "oldUri": uri, "newUri": uri }] } }),
            json!({ "documentChanges": [{ "textDocument": { "uri": uri, "version": 1 }, "edits": [edit] }, { "kind": "create", "uri": uri }], "changes": { uri: [edit] } }),
            json!([{ "position": { "line": 1, "character": 1 }, "label": [{ "value": "x" }], "kind": 1, "paddingLeft": true }]),
            json!({ "resultId": "1", "data": [1, 2, 3, 0, 1], "edits": [{ "start": 1, "deleteCount": 2, "data": [1] }] }),
            json!({ "uri": uri, "version": 1, "diagnostics": [{ "range": range, "severity": 1, "code": { "value": 1 }, "message": "m", "tags": [1],
                "relatedInformation": [{ "location": { "uri": uri, "range": range }, "message": "m" }] }] }),
            json!([{ "startLine": 1, "endLine": 3 }, { "range": range, "color": { "red": 1, "green": 0.5, "blue": 0, "alpha": 1 } }, { "range": range, "parent": { "range": range } }]),
            json!({ "placeholder": "x", "range": range }),
            json!({ "registrations": [{ "id": "1", "method": "textDocument/hover", "registerOptions": {} }], "unregisterations": [{ "id": "1", "method": "x" }] }),
            json!({ "completionProvider": { "triggerCharacters": ["."] }, "semanticTokensProvider": { "legend": { "tokenTypes": ["type"], "tokenModifiers": ["readonly"] } },
                "workspace": { "fileOperations": { "willRename": { "filters": [{ "pattern": { "glob": "**", "matches": "file" } }] } } } }),
        ];
        let legend = Legend::default();
        let text = Rope::from_str("fn a() {}\r\n  é😀b\n");
        let read = |answer: &Value| {
            let edits = |edits: &[(Span, String)]| _ = crate::state::document::placed(&text, crate::state::document::LineEnding::Crlf, edits);
            for span in parse_ranges(answer).into_iter().chain(parse_holding(answer)).chain(parse_span(answer)) {
                edits(&[(span, "x".into())]);
            }
            edits(&parse_edits(answer));
            for fix in parse_workspace_edit(answer) {
                if let Fix::Edit { edits: made, .. } = fix {
                    edits(&made);
                }
            }
            for item in parse_completions(&answer.to_string()).0 {
                edits(&item.extra);
                edits(&item.over.map(|over| (over, item.insert.clone())).into_iter().collect::<Vec<_>>());
            }
            let everything = Span { line: 0, character: 0, end_line: usize::MAX, end_character: 0 };
            let numbers = token_numbers(answer, &[1, 2, 3, 4, 5]).unwrap_or_default();
            tokens_on(&parse_tokens(&numbers, &legend), &everything);
            _ = (parse_hints(answer), parse_hover(answer), parse_symbols(answer), parse_stop(answer), parse_naming(answer));
            _ = (parse_code_actions(answer, answer), parse_described(answer), parse_blocks(answer), parse_colors(answer), parse_spellings(answer));
            _ = (parse_signature(answer), parse_named(answer), parse_locations(answer), parse_diagnostics(answer), parse_legend(answer));
            _ = (parse_related(answer, Ask::Callers), parse_related(answer, Ask::Subtypes), link_at(answer, 1, 1), abilities_of(answer));
            _ = (capable_of(answer, &parse_registrations(answer)), parse_unregistrations(answer), hears_of(answer, "willRename", Path::new("/a.b")));
            _ = parse_pulled(answer.clone());
        };
        let junk = [Value::Null, json!(-1), json!(u64::MAX), json!(u32::MAX), json!(1.0e300), json!(""), json!("é"), json!([]), json!([[]]), json!({}), json!(true)];
        let whole_line = json!({ "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": f64::MAX } });
        let whole_line = [(parse_span(&whole_line).expect("a span"), String::new())];
        let placed = crate::state::document::placed(&text, crate::state::document::LineEnding::Crlf, &whole_line);
        assert_eq!(placed, Some(vec![(11, 16, String::new())]), "to the end of the line");
        for answer in &answers {
            read(answer);
            let mut places = Vec::new();
            spots(answer, String::new(), &mut places);
            for place in &places {
                for bad in &junk {
                    let mut spoiled = answer.clone();
                    *spoiled.pointer_mut(place).expect("a place in it") = bad.clone();
                    read(&spoiled);
                }
            }
        }
    }

    /// A property says that its values come next.
    #[test]
    fn a_row_may_say_there_is_more_to_pick() {
        let (items, ..) = parse_completions(
            r#"[{ "label": "display", "command": { "title": "Suggest", "command": "editor.action.triggerSuggest" } },
                { "label": "x", "command": { "title": "", "command": "some.other" } }, { "label": "y" }]"#,
        );
        assert_eq!(items.iter().map(|item| item.goes_on).collect::<Vec<_>>(), [true, false, false]);
    }

    /// The three ways a server says what a row inserts, and the two shapes of
    /// the list holding them.
    #[test]
    fn completions_come_out_of_every_shape_the_protocol_has() {
        // A bare array is a complete list.
        let (spaced, ..) = parse_completions(r#"[{ "label": " add", "filterText": "add" }]"#);
        assert_eq!(spaced[0].label, "add", "as clangd writes it");
        let (items, incomplete, _) = parse_completions(r#"[{ "label": "len" }]"#);
        assert_eq!(items.len(), 1);
        assert!(!incomplete);
        // The label stands in for everything the item did not say.
        assert_eq!(items[0].insert, "len");
        assert_eq!(items[0].commits, None);

        // What accepts a row, said once for the list and by a row for itself.
        let (rows, _, commits) = parse_completions(
            r#"{ "itemDefaults": { "commitCharacters": [".", ","] }, "items": [{ "label": "a" }, { "label": "b", "commitCharacters": [] }] }"#,
        );
        assert_eq!(commits, Some(vec!['.', ',']));
        assert_eq!((&rows[0].commits, &rows[1].commits), (&None, &Some(Vec::new())));
        assert_eq!(items[0].filter, "len");
        assert_eq!(items[0].sort, "len");

        let answer = json!({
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
                { "label": "bad", "additionalTextEdits": 3 },
                { "label": "far", "data": { "id": 7 },
                  "labelDetails": { "detail": "(use std::far)", "description": "far::far" } },
            ],
        })
        .to_string();
        let (items, incomplete, _) = parse_completions(&answer);
        assert!(incomplete, "the server wants asking again");
        assert_eq!(items.len(), 4, "a row that cannot be read loses only itself");
        let far = &items[3];
        assert_eq!((far.suffix.as_str(), far.detail.as_str(), far.resolvable), ("(use std::far)", "far::far", true));
        assert!(completion_row(&answer, far.index).unwrap().get().contains("\"id\":7"), "found again by its place");
        assert!(!items[0].resolvable);
        assert!(items[0].snippet);
        assert_eq!(items[0].insert, "push($0)");
        // The edit says both what goes in and where the run it replaces
        // starts — the *insert* range, never the one that eats the rest of
        // the word.
        assert_eq!(items[1].insert, "#[derive($1)]");
        assert_eq!(items[1].over.map(|over| (over.line, over.character)), Some((3, 4)));
        assert_eq!(items[1].filter, "derive");
        assert_eq!(items[1].detail, "attribute");
        assert_eq!(items[1].extra.len(), 1, "the import it needs comes with it");
        // Both spellings of "do not use this any more".
        assert!(items[2].deprecated);
        assert!(!items[0].deprecated);

        // Nothing at all, in both spellings, is no rows rather than a row.
        assert!(parse_completions("null").0.is_empty());
        assert!(parse_completions(r#"{ "items": [] }"#).0.is_empty());
        // A row with no label is a row with nothing to show.
        assert!(parse_completions(r#"[{ "detail": "x" }]"#).0.is_empty());
    }

    /// The name of a complaint goes with who makes it.
    #[test]
    fn a_complaint_is_named_as_it_can_be_looked_up() {
        let range = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 1 } });
        let source = |mut item: Value| {
            item["range"] = range.clone();
            parse::diagnostics_of(&[item]).remove(0).source
        };
        assert_eq!(source(json!({ "source": "rustc", "code": "E0308" })).as_deref(), Some("rustc E0308"));
        assert_eq!(source(json!({ "source": "typescript", "code": 2322 })).as_deref(), Some("typescript 2322"));
        assert_eq!(source(json!({ "code": null })), None);
    }

    /// An argument named by its text is found among the arguments, not in the
    /// name of what is called or in one before it.
    #[test]
    fn an_argument_is_not_found_in_the_name_of_the_call() {
        let signature = |active: u64| {
            parse_signature(&json!({
                "activeParameter": active,
                "signatures": [{ "label": "map(ab, a)", "parameters": [{ "label": "ab" }, { "label": "a" }] }],
            }))
            .and_then(|said| said.all[said.shown].active)
        };
        assert_eq!(signature(0), Some((4, 6)));
        assert_eq!(signature(1), Some((8, 9)));
        let empty = json!({ "activeParameter": 1, "signatures": [{ "label": "f(a, b)", "activeParameter": null, "parameters": [{ "label": "a" }, { "label": "b" }] }] });
        assert_eq!(parse_signature(&empty).and_then(|said| said.all[said.shown].active), Some((5, 6)), "left empty is not said");
    }

    /// An offer's edit may be a snippet, in the protocol's shape or in
    /// rust-analyzer's: its text goes in, and where to type is told apart.
    #[test]
    fn an_offer_says_where_to_go_on_typing() {
        let range = json!({ "start": { "line": 1, "character": 0 }, "end": { "line": 1, "character": 0 } });
        let offer = |edit: Value| json!({
            "command": { "title": "rename", "command": NAME_IT },
            "edit": { "documentChanges": [{ "textDocument": { "uri": "file:///x.rs", "version": 1 }, "edits": [edit] }] },
        });
        for edit in [
            json!({ "range": range, "newText": "let $0name = {\\};", "insertTextFormat": 2 }),
            json!({ "range": range, "snippet": { "kind": "snippet", "value": "let $0name = {\\};" } }),
        ] {
            let offer = offer(edit);
            let stop = parse_stop(&offer).expect("a place");
            assert_eq!((stop.text.as_str(), stop.run, stop.named), ("let name = {};", (4, 4), true));
            let [Fix::Edit { edits, .. }] = &parse_workspace_edit(&offer["edit"])[..] else { panic!("one file") };
            assert_eq!(edits[0].1, stop.text);
        }
        let plain = offer(json!({ "range": range, "newText": "cost: $0" }));
        assert_eq!(parse_stop(&plain), None);
        let [Fix::Edit { edits, .. }] = &parse_workspace_edit(&plain["edit"])[..] else { panic!("one file") };
        assert_eq!(edits[0].1, "cost: $0");
    }

    /// Every overload is kept, each with its own argument, and the one the
    /// server is at is shown.
    #[test]
    fn every_overload_of_a_call_is_read() {
        let said = parse_signature(&json!({ "activeSignature": 1, "activeParameter": 0, "signatures": [
            { "label": "f(a)", "parameters": [{ "label": "a" }] },
            { "label": "f(long)", "parameters": [{ "label": "long" }] },
        ] })).expect("signatures");
        assert_eq!(said.shown, 1);
        assert_eq!(said.all.iter().map(|one| one.active).collect::<Vec<_>>(), [Some((2, 3)), Some((2, 6))]);
        assert!(parse_signature(&json!({ "signatures": [] })).is_none());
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
        let twice: Vec<&Value> = bare.as_array().into_iter().flatten().cycle().take(2).collect();
        assert_eq!(parse_ranges(&json!(twice)).len(), 1, "one place is one");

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

        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn_with(tx, Language::Toml, &[&script.to_string_lossy()]);
        let path = dir.join("x.toml");
        let mut doc = Document::new(
            Some(path.clone()),
            Rope::from_str("one = 1\ntwo = 2\nthree = 3\n"),
        );
        doc.told();
        doc.lsp_synced = doc.version;
        handle.did_open(to(None), path.clone(), Language::Toml,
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
            to(None),
            doc.version,
            doc.text.clone(),
            Some(changes),
        );

        // The hover is answered with the file as the server has it, and the
        // query flushes the changes ahead of itself.
        handle.query(7, Ask::Hover, path, to(None), 0, 0, Detail::None, None);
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
        let path = dir.join("nobody-has-this-open.yaml");
        std::fs::write(&path, "borrowed: true\n").expect("write the file");

        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn_with(tx, Language::Yaml, &[&script.to_string_lossy()]);
        // Straight to the question: no `did_open`, because nothing here is
        // showing that file. The echo server answers a hover with the text it
        // was given, so the answer *is* whether it was given any.
        handle.query(9, Ask::Hover, path, to(None), 0, 0, Detail::None, None);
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

    /// A server that asks as much as it is asked, and answers a hover with
    /// everything it was told.
    const NOSY_SERVER: &str = r#"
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
    body = json.dumps(dict(jsonrpc='2.0', **msg)).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
    sys.stdout.buffer.flush()
def ranged(line, a, b): return {'start': {'line': line, 'character': a}, 'end': {'line': line, 'character': b}}
told, pulls, uri, held = {}, 0, '', None
while True:
    msg = read()
    method, id = msg.get('method'), msg.get('id')
    params = msg.get('params') or {}
    if method == 'textDocument/didChange' and 'e' not in told:
        told['before'] = params['textDocument']['version']
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'hoverProvider': True,
            'completionProvider': {'resolveProvider': True}, 'diagnosticProvider': {}}}})
        send({'id': 'c', 'method': 'workspace/configuration',
              'params': {'items': [{'section': 'css'}, {'section': 'css.lint'}, {}]}})
        send({'id': 'u', 'method': 'no/suchThing'})
    elif method == 'textDocument/didOpen':
        uri = params['textDocument']['uri']
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': uri, 'diagnostics': [
            {'range': ranged(0, 0, 1), 'message': 'pushed', 'tags': [1]}, {'message': 'nowhere'}]}})
    elif method == 'textDocument/diagnostic':
        pulls += 1
        if pulls == 1:
            send({'id': id, 'error': {'code': -32802, 'message': 'busy', 'data': {'retriggerRequest': True}}})
        else:
            send({'id': id, 'result': {'kind': 'full', 'resultId': 'r', 'items': [
                {'range': ranged(0, 2, 3), 'message': 'pulled ' + str(params.get('previousResultId'))}]}})
    elif method == 'textDocument/completion':
        send({'id': id, 'result': [{'label': 'plain'}, {'label': 'far', 'data': 5}]})
    elif method == 'completionItem/resolve':
        send({'id': id, 'result': dict(params, additionalTextEdits=[
            {'range': ranged(0, 0, 0), 'newText': 'import %d\n' % params['data']}])})
    elif method == 'textDocument/hover':
        held = id
        send({'id': 'e', 'method': 'workspace/applyEdit', 'params': {'edit': {'changes': {
            uri: [{'range': ranged(0, 0, 1), 'newText': 'y'}]}}}})
    elif method is None and id == 'e':
        told['e'] = msg.get('result')
        send({'id': held, 'result': {'contents': json.dumps(told)}})
    elif method is None and id in ('c', 'u'):
        told[id] = msg['result'] if 'result' in msg else msg['error']['code']
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;

    #[test]
    fn a_server_that_asks_is_answered_and_one_that_waits_is_asked() {
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let dir = crate::testing::temp_root().join("murci-lsp-nosy");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("nosy-server.py");
        std::fs::write(&script, NOSY_SERVER).expect("write the server");
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn_with(tx, Language::Php, &[&script.to_string_lossy()]);
        let path = dir.join("x.php");
        let until = std::time::Instant::now() + Duration::from_secs(20);
        let wait = |want: &mut dyn FnMut(&Action) -> bool| loop {
            match rx.recv_deadline(until) {
                Ok(action) if want(&action) => return action,
                Ok(_) => {}
                Err(_) => panic!("nothing came"),
            }
        };
        handle.did_open(to(None), path.clone(), Language::Php, 3, Rope::from_str("x y\n"));

        // Pushed and pulled come apart, the unreadable one lost, and being
        // turned away the first time is asked again.
        let mut heard = Vec::new();
        wait(&mut |action| {
            if let Action::Diagnostics { items, said, .. } = action {
                heard.extend(items.iter().map(|item| (*said, item.message.clone(), item.unused)));
            }
            heard.iter().any(|(said, ..)| *said == Channel::Pulled) && heard.iter().any(|(said, ..)| *said == Channel::Pushed)
        });
        assert!(heard.contains(&(Channel::Pushed, "pushed".to_string(), true)), "{heard:?}");
        assert!(heard.contains(&(Channel::Pulled, "pulled None".to_string(), false)), "{heard:?}");

        // The rest of a row is asked for by its place in the answer.
        handle.query(1, Ask::Complete, path.clone(), to(None), 0, 1, Detail::None, None);
        let listed = wait(&mut |action| matches!(action, Action::LspReply { request: 1, .. }));
        let Action::LspReply { reply: LspReply::Completions { items, .. }, .. } = listed else { panic!("no list") };
        assert!(!items[0].resolvable && items[1].resolvable);
        handle.resolve(2, Ask::Resolve, 1, items[1].index, path.clone(), to(None));
        let rest = wait(&mut |action| matches!(action, Action::LspReply { request: 2, .. }));
        let Action::LspReply { reply: LspReply::Resolved(edits), .. } = rest else { panic!("no import") };
        assert_eq!(edits[0].1, "import 5\n");
        // One of a list since replaced is nothing to add, not a failure.
        handle.resolve(3, Ask::Resolve, 99, 0, path.clone(), to(None));
        let gone = wait(&mut |action| matches!(action, Action::LspReply { request: 3, .. }));
        assert!(matches!(gone, Action::LspReply { reply: LspReply::Empty, .. }));

        // An edit it asks for says which text it is for, and it hears whether
        // that was still the text.
        handle.query(4, Ask::Hover, path.clone(), to(None), 0, 1, Detail::None, None);
        let wanted = wait(&mut |action| matches!(action, Action::LspApplyEdit { .. }));
        let Action::LspApplyEdit { asked, fixes } = wanted else { unreachable!() };
        assert!(matches!(&fixes[..], [Fix::Edit { version: Some(3), .. }]), "{fixes:?}");
        // What changed since is heard of before the answer.
        handle.did_change(path.clone(), to(None), 4, Rope::from_str("x z\n"), None);
        handle.applied(asked, false);
        let told = wait(&mut |action| matches!(action, Action::LspReply { request: 4, .. }));
        let Action::LspReply { reply: LspReply::Hover(told), .. } = told else { panic!("no hover") };
        let told: Value = serde_json::from_str(&told).expect("what it was told");
        assert_eq!(told["e"], json!({ "applied": false }));
        assert_eq!(told["before"], json!(4));
        assert_eq!(told["c"], json!([{}, null, null]), "a subject is an object, a setting in it is nothing");
        assert_eq!(told["u"], json!(-32601), "a question nobody knows is refused, not left");
        handle.shutdown();
    }

    /// One that will not start says why, once, and is not tried again; and one
    /// that says nothing keeps no question longer than it is worth.
    #[test]
    fn a_server_that_does_not_start_holds_nothing_up() {
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let dir = crate::testing::temp_root().join("murci-lsp-refuses");
        let _ = std::fs::create_dir_all(&dir);
        let refuses = dir.join("refuses.py");
        let error = FAKE_SERVER.replace("'result': {'capabilities': {}}", "'error': {'code': 1, 'message': 'no project here'}");
        std::fs::write(&refuses, error).expect("write the server");
        let mute = dir.join("mute.py");
        std::fs::write(&mute, "import sys\nsys.stdin.buffer.read()\n").expect("write the server");
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut config = said(Language::Java, "refuses", &[&refuses.to_string_lossy()]);
        let other = said(Language::C, "mute", &[&mute.to_string_lossy()]);
        config.chosen.extend(other.chosen);
        config.servers.insert("mute".into(), other.servers["mute"].clone());
        let handle = spawn(tx);
        tell(&handle, config.clone());
        let failed = |name: &str, within: u64| {
            let until = std::time::Instant::now() + Duration::from_secs(within);
            while let Ok(action) = rx.recv_deadline(until) {
                if let Action::LspStatusChanged { by, status: LspStatus::Failed(why) } = action
                    && *by.0 == *name
                {
                    return Some(why);
                }
            }
            None
        };
        let java = dir.join("X.java");
        handle.did_open(("refuses".into(), None), java.clone(), Language::Java, 1, Rope::from_str("class X {}\n"));
        assert_eq!(failed("refuses", 15).as_deref(), Some("no project here"));
        handle.did_open(("refuses".into(), None), java, Language::Java, 1, Rope::from_str("class X {}\n"));
        let until = std::time::Instant::now() + Duration::from_secs(1);
        let mut statuses = Vec::new();
        while let Ok(action) = rx.recv_deadline(until) {
            if let Action::LspStatusChanged { status, .. } = action {
                statuses.push(status);
            }
        }
        assert!(matches!(&statuses[..], [LspStatus::Failed(why)] if why == "no project here"), "started again, or said nothing: {statuses:?}");

        config.answer_timeout_ms = 200;
        tell(&handle, config);
        let c = dir.join("x.c");
        handle.query(8, Ask::Format, c, ("mute".into(), None), 0, 0, Detail::None, Some(Duration::from_millis(50)));
        let asked = std::time::Instant::now();
        let reply = loop {
            match rx.recv_timeout(Duration::from_secs(10)) {
                Ok(Action::LspReply { request: 8, reply }) => break reply,
                Ok(_) => {}
                Err(_) => panic!("the question was never answered"),
            }
        };
        assert!(matches!(&reply, LspReply::Failed(why) if why.contains("still starting")), "{reply:?}");
        assert!(asked.elapsed() < Duration::from_secs(5));
        assert!(failed("mute", 15).is_some(), "one that never answers is given up on");
        handle.shutdown();
    }

    #[test]
    fn meaning_and_hints_are_read_off_the_wire() {
        let legend = parse_legend(&json!({ "semanticTokensProvider": { "legend": {
            "tokenTypes": ["keyword", "variable", "method"], "tokenModifiers": ["declaration", "readonly"] } } }));
        // A keyword is the grammar's, a constant is a variable never written.
        let data = json!({ "data": [1, 2, 3, 0, 0, 0, 4, 5, 1, 0, 0, 6, 1, 1, 2, 2, 1, 4, 2, 0] });
        assert_eq!(
            parse_tokens(&token_numbers(&data, &[]).unwrap(), &legend),
            [
                Token { line: 1, character: 6, length: 5, scope: "variable" },
                Token { line: 1, character: 12, length: 1, scope: "constant" },
                Token { line: 3, character: 1, length: 4, scope: "entity.name.function" },
            ]
        );
        let hints = parse_hints(&json!([
            { "position": { "line": 2, "character": 9 }, "label": "x:", "kind": 2 },
            { "position": { "line": 2, "character": 5 }, "label": [{ "value": ": " }, { "value": "Vec<u8>" }], "kind": 1 },
            { "label": "nowhere" },
        ]));
        assert_eq!(
            hints,
            [Hint { line: 2, character: 5, label: ": Vec<u8>".into() }],
            "the name of a parameter has nothing to say at the end of a line"
        );
        let padded = |label: &str| {
            let hints = json!([{ "position": { "line": 0, "character": 1 }, "label": label, "paddingLeft": true, "kind": 1 }]);
            parse_hints(&hints).pop().map(|hint| hint.label)
        };
        assert_eq!(padded("int").as_deref(), Some(" int"), "as Go writes one");
        assert_eq!(padded(": number").as_deref(), Some(": number"));
        assert_eq!(padded(" "), None);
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

        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn_with(tx, Language::Lua, &[&script.to_string_lossy()]);
        let path = dir.join("x.lua");
        handle.did_open(to(None), path.clone(), Language::Lua,
            1,
            Rope::from_str("function f() end\n"),
        );
        handle.query(42, Ask::Hover, path, to(None), 0, 9, Detail::None, None);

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

    /// A restart kills the server and hands its files back to be announced
    /// again, and the killed process saying it ended is not taken for its
    /// replacement failing. The log is what the server wrote, either way.
    #[test]
    fn a_restart_hands_the_files_back_and_the_old_process_stays_quiet() {
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let dir = crate::testing::temp_root().join("murci-lsp-restart");
        let _ = std::fs::create_dir_all(&dir);
        let script = dir.join("chatty-server.py");
        let chatty = FAKE_SERVER.replacen(
            "import sys, json\n",
            "import sys, json\nsys.stderr.buffer.write(b'hello from stderr\\n'); sys.stderr.flush()\nnote = json.dumps({'jsonrpc': '2.0', 'method': 'window/logMessage', 'params': {'type': 2, 'message': 'noted'}})\nsys.stdout.buffer.write(('Content-Length: %d\\r\\n\\r\\n%s' % (len(note), note)).encode()); sys.stdout.flush()\n",
            1,
        );
        std::fs::write(&script, chatty).expect("write fake server");
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn_with(tx, Language::Go, &[&script.to_string_lossy()]);
        let path = dir.join("x.go");
        let open = || handle.did_open(to(None), path.clone(), Language::Go, 1, Rope::from_str("package x\n"));
        let wait = |want: &dyn Fn(&Action) -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            loop {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                match rx.recv_timeout(left) {
                    Ok(action) if want(&action) => return action,
                    Ok(Action::LspStatusChanged { status: LspStatus::Failed(why), .. }) => {
                        panic!("the server was taken for failed: {why}")
                    }
                    Ok(_) => continue,
                    Err(_) => panic!("nothing came"),
                }
            }
        };
        let running = |a: &Action| {
            matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })
        };
        open();
        wait(&running);

        let log = loop {
            handle.server(ServerOp::Log, to(None));
            let Action::LspLog { log, .. } = wait(&|a| matches!(a, Action::LspLog { .. })) else { unreachable!() };
            let log = log.expect("a running server has a log");
            if log.contains("hello") && log.contains("noted") {
                break log;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        assert_eq!(log, "warning: noted\n\nOn stderr:\nhello from stderr\n");

        // A question the server never answers — the stand-in ignores what it
        // does not know — is failed when the server goes, not left owed.
        handle.query(7, Ask::Definition, path.clone(), to(None), 0, 0, Detail::None, None);
        handle.server(ServerOp::Restart, to(None));
        let owed = wait(&|a| matches!(a, Action::LspReply { request: 7, .. }));
        assert!(matches!(owed, Action::LspReply { reply: LspReply::Failed(_), .. }));
        let Action::LspProcessEnded(pid) = wait(&|a| matches!(a, Action::LspProcessEnded(_))) else { unreachable!() };
        let lost = wait(&|a| matches!(a, Action::LspServerLost { .. }));
        assert!(matches!(lost, Action::LspServerLost { reopen: true, .. }));
        // The killed process is reaped, not left in the process table.
        if cfg!(target_os = "linux") {
            let stat = std::path::PathBuf::from(format!("/proc/{pid}/stat"));
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while stat.exists() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert!(!stat.exists(), "process {pid} was never reaped");
        }
        // The state answers a lost file by announcing it again.
        open();
        wait(&running);
        // Long enough for the killed process's reader to have said it ended;
        // a `Failed` in that time panics in `wait`.
        let quiet = std::time::Instant::now() + Duration::from_millis(500);
        while let Ok(action) = rx.recv_deadline(quiet) {
            assert!(
                !matches!(action, Action::LspStatusChanged { status: LspStatus::Failed(_), .. }),
                "the old process ending was taken for the new one failing"
            );
        }
        // Stopped, its log is still there to read: a server that is gone is
        // the one whose log is wanted.
        handle.server(ServerOp::Stop, to(None));
        wait(&|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Stopped, .. }));
        handle.server(ServerOp::Log, to(None));
        let Action::LspLog { log, .. } = wait(&|a| matches!(a, Action::LspLog { .. })) else { unreachable!() };
        assert!(log.is_some_and(|log| log.contains("hello from stderr")));

        // Released for its files to be replaced, it is gone by the time the
        // answer comes, and one that does not run holds nobody up.
        handle.server(ServerOp::Restart, to(None));
        open();
        wait(&running);
        handle.release(vec![(to(None)), (to(None))]);
        if cfg!(target_os = "linux") {
            let Action::LspProcessEnded(pid) = wait(&|a| matches!(a, Action::LspProcessEnded(_))) else { unreachable!() };
            assert!(!std::path::PathBuf::from(format!("/proc/{pid}")).exists());
        }
        handle.release(Vec::new());
        handle.shutdown();
    }

    /// A server that keeps dying is given up on: the next file that asks for
    /// it does not start it again, and a restart by name does.
    #[test]
    fn a_server_that_keeps_dying_is_not_started_again_until_restarted() {
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn_with(tx, Language::Ruby, &["-c", "exit(1)"]);
        let path = crate::testing::temp_root().join("x.rb");
        let open = || handle.did_open(to(None), path.clone(), Language::Ruby, 1, Rope::from_str("x = 1\n"));
        let starts = |within: Duration| {
            let until = std::time::Instant::now() + within;
            let mut started = 0;
            let mut failed = 0;
            while let Ok(action) = rx.recv_deadline(until) {
                match action {
                    Action::LspStatusChanged { status: LspStatus::Starting(_), .. } => started += 1,
                    Action::LspStatusChanged { status: LspStatus::Failed(_), .. } => {
                        failed += 1;
                        break;
                    }
                    _ => {}
                }
            }
            (started, failed)
        };
        for strike in 1..=MAX_CRASHES + 1 {
            open();
            assert_eq!(starts(Duration::from_secs(10)), (1, 1), "strike {strike}");
        }
        open();
        assert_eq!(starts(Duration::from_secs(5)), (0, 1), "not started again after giving up, and said so");
        // Asked about by name, it says why there is no answer.
        handle.query(5, Ask::Hover, path.clone(), to(None), 0, 0, Detail::None, None);
        let reply = loop {
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Action::LspReply { request: 5, reply }) => break reply,
                Ok(_) => continue,
                Err(_) => panic!("the question was never answered"),
            }
        };
        assert!(matches!(&reply, LspReply::Failed(why) if why.contains("keeps failing")), "{reply:?}");
        handle.server(ServerOp::Restart, to(None));
        open();
        assert_eq!(starts(Duration::from_secs(10)).0, 1, "a restart forgives it");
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

        for plan in Language::ALL.iter().flat_map(|language| install_plans(*language, &Default::default())) {
            assert_eq!(plan.root, root);
            // rustup is the one documented exception: a toolchain component
            // belongs to the toolchain, and rustup is already per-user.
            let elsewhere = plan.steps.iter().any(|s| s.argv[0] == "rustup");
            assert_eq!(plan.is_ours(), !elsewhere);
            if elsewhere {
                continue;
            }
            // Asking whether what it needs is there writes nothing.
            for step in plan.steps.iter().filter(|step| step.argv[1..] != ["-version"]) {
                let mentions = step
                    .argv
                    .iter()
                    .chain(step.env.iter().map(|(_, value)| value))
                    .any(|word| word.contains(&root_text));
                assert!(
                    mentions || plan.unfinished().is_some_and(|dir| dir.starts_with(&root)),
                    "{}: `{}` does not write into {root_text}",
                    plan.command,
                    step.argv.join(" ")
                );
                // And no placeholder survives into something we would run.
                assert!(!step.argv.iter().any(|a| a.contains('{')));
            }
        }

        // A server sitting in our own bin directory is the one that runs, not
        // whatever a bare name would have found on PATH.
        let ours = root.join("bin").join(format!("pretend-language-server{}", crate::workers::program::ENDINGS[0]));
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

    /// Held by the tests that run a stand-in for the same language.
    static HTML: Mutex<()> = Mutex::new(());

    /// A stand-in run for `language`, and what waits for something from it.
    #[expect(clippy::type_complexity, reason = "a closure cannot be named")]
    fn stand_in(language: Language, name: &str, body: &str) -> Option<(LspHandle, PathBuf, impl Fn(u64, &dyn Fn(&Action) -> bool) -> Option<Action>)> {
        Command::new("python3").arg("-V").output().ok()?;
        let dir = crate::testing::temp_root().join(name);
        std::fs::create_dir_all(&dir).ok()?;
        let script = dir.join("server.py");
        std::fs::write(&script, body).ok()?;
        let (tx, rx) = crossbeam_channel::unbounded();
        let wait = move |ms: u64, want: &dyn Fn(&Action) -> bool| {
            let until = std::time::Instant::now() + Duration::from_millis(ms);
            std::iter::from_fn(|| rx.recv_deadline(until).ok()).find(|action| want(action))
        };
        Some((spawn_with(tx, language, &[&script.to_string_lossy()]), dir.join("x"), wait))
    }

    /// The questions in two halves, the ones about a kind, and what a server
    /// says of files it was never told of.
    const THOROUGH: &str = r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'callHierarchyProvider': True,
            'documentLinkProvider': {'resolveProvider': True}, 'codeLensProvider': {},
            'executeCommandProvider': {'commands': ['go']}, 'codeActionProvider': {'resolveProvider': True},
            'semanticTokensProvider': {'legend': {'tokenTypes': ['class'], 'tokenModifiers': []}, 'full': True},
            'workspace': {'fileOperations': dict.fromkeys(['willRename', 'willDelete', 'didDelete', 'didCreate'], {'filters': [{'pattern': {'glob': '**/*.{md,markdown}', 'matches': 'file'}}]})}, 'colorProvider': True}}})
    elif method == 'textDocument/didOpen':
        uri = params['textDocument']['uri']
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': uri + 'other', 'diagnostics': [
            {'range': ranged(0, 0, 1), 'message': 'elsewhere'}]}})
    elif method == 'textDocument/prepareCallHierarchy':
        send({'id': id, 'result': [{'name': 'f', 'kind': 12, 'uri': uri, 'data': 7}]})
    elif method == 'callHierarchy/incomingCalls':
        caller = {'name': 'g%d' % params['item']['data'], 'kind': 12, 'uri': uri, 'selectionRange': ranged(0, 0, 1)}
        send({'id': id, 'result': [{'from': caller, 'fromRanges': [ranged(3, 1, 2), ranged(4, 1, 2)]}]})
    elif method == 'textDocument/documentLink':
        send({'id': id, 'result': [{'range': ranged(0, 0, 2), 'data': 'near'}, {'range': ranged(0, 3, 9), 'data': 'far'}]})
    elif method == 'documentLink/resolve':
        send({'id': id, 'result': dict(params, target='https://' + params['data'])})
    elif method == 'textDocument/codeLens':
        send({'id': id, 'result': [{'range': ranged(5, 0, 1), 'command': {'title': 'run', 'command': 'go'}},
            {'range': ranged(6, 0, 1), 'command': {'title': 'peek', 'command': 'editor.peek'}}, {'range': ranged(7, 0, 1)}]})
    elif method == 'textDocument/codeAction':
        send({'id': id, 'result': [{'title': 'late', 'kind': params['context']['only'][0], 'data': 3}]})
    elif method == 'codeAction/resolve':
        send({'id': id, 'result': dict(params, edit={'changes': {uri: [{'range': ranged(0, 0, 0), 'newText': 'n%d' % params['data']}]}})})
    elif method == 'textDocument/semanticTokens/full':
        send({'id': id, 'result': {'data': [1, 0, 2, 0, 0, 8, 0, 2, 0, 0]}})
    elif method == 'workspace/willDeleteFiles':
        send({'id': id, 'result': {'changes': {uri: [{'range': ranged(0, 0, 0), 'newText': 'd'}]}}})
    elif method in ('workspace/didDeleteFiles', 'workspace/didCreateFiles'):
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': params['files'][0]['uri'], 'diagnostics': [
            {'range': ranged(0, 0, 1), 'message': method}]}})
    elif method == 'textDocument/colorPresentation':
        said = 'C(%d)' % round(params['color']['red'] * 255)
        send({'id': id, 'result': [{'label': said}, {'label': 'x', 'textEdit': {'range': params['range'], 'newText': 'edit'}}]})
    elif method == 'workspace/willRenameFiles':
        send({'id': id, 'result': {'changes': {params['files'][0]['newUri']: [{'range': ranged(0, 0, 0), 'newText': 'm'}]}}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;

    #[test]
    fn a_question_in_two_halves_has_one_answer() {
        let body = answering(THOROUGH);
        let Some((handle, dir, wait)) = stand_in(Language::Markdown, "murci-lsp-thorough", &body) else { return };
        let path = dir.with_file_name("x.md");
        handle.did_open(to(None), path.clone(), Language::Markdown, 1, Rope::from_str("a bcdefgh\n"));
        let elsewhere = wait(20_000, &|a| matches!(a, Action::Diagnostics { items, .. } if !items.is_empty()));
        assert!(matches!(elsewhere, Some(Action::Diagnostics { path: at, .. }) if at != path));

        let answer = |request: u64| match wait(10_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request)) {
            Some(Action::LspReply { reply, .. }) => reply,
            _ => panic!("no answer to {request}"),
        };
        let ask = |request, kind, detail| {
            handle.query(request, kind, path.clone(), to(None), 0, 4, detail, None);
            answer(request)
        };
        let LspReply::Related(callers) = ask(1, Ask::Callers, Detail::None) else { panic!("no callers") };
        let lines: Vec<_> = callers.iter().map(|caller| (caller.name.as_str(), caller.loc.line)).collect();
        assert_eq!(lines, [("g7", 3), ("g7", 4)], "a row for each call");
        assert!(matches!(ask(2, Ask::Supertypes, Detail::None), LspReply::Failed(_)), "it never said it could");
        let link = ask(3, Ask::Link, Detail::At { line: 0, character: 4 });
        assert!(matches!(&link, LspReply::Link(target) if target == "https://far"), "{link:?}");
        let LspReply::Actions(lenses) = ask(4, Ask::Lenses, Detail::None) else { panic!("no lenses") };
        assert_eq!(lenses.iter().map(|lens| lens.title.as_str()).collect::<Vec<_>>(), ["run"], "only what can be run");

        let run = Span { line: 0, character: 0, end_line: 1, end_character: 0 };
        let LspReply::Actions(offers) = ask(5, Ask::OrganizeImports, Detail::Run(run)) else { panic!("no offers") };
        assert_eq!(offers[0].kind, "source.organizeImports", "asked for by kind");
        handle.invoke(6, 5, 0, false, path.clone(), to(None), None);
        let LspReply::Edits(fixes) = answer(6) else { panic!("the edit was not asked for") };
        assert!(matches!(&fixes[..], [Fix::Edit { edits, .. }] if edits[0].1 == "n3"), "{fixes:?}");

        let shown = Span { line: 5, character: 0, end_line: 20, end_character: 0 };
        let LspReply::Tokens(tokens) = ask(7, Ask::Tokens, Detail::Run(shown)) else { panic!("no colours") };
        assert_eq!(tokens.iter().map(|token| token.line).collect::<Vec<_>>(), [9], "the lines asked about, of all of them");

        let to = path.with_file_name("y.md");
        handle.moving(8, vec![(path.clone(), to.clone())]);
        let LspReply::Edits(fixes) = answer(8) else { panic!("nothing to change") };
        assert!(matches!(&fixes[..], [Fix::Edit { path, .. }] if *path == to), "{fixes:?}");
        handle.deleting(9, vec![to.clone()]);
        assert!(matches!(answer(9), LspReply::Edits(fixes) if matches!(&fixes[..], [Fix::Edit { path: at, .. }] if *at == path)));
        let told = |method: &str| {
            wait(10_000, &|a| matches!(a, Action::Diagnostics { path, items, .. } if *path == to && items.iter().any(|item| item.message == method)))
        };
        handle.created(vec![to.with_extension("rs"), to.clone()]);
        assert!(told("workspace/didCreateFiles").is_some(), "told of its own files");
        handle.deleted(vec![to.clone()]);
        assert!(told("workspace/didDeleteFiles").is_some());

        let over = Span { line: 0, character: 2, end_line: 0, end_character: 5 };
        let LspReply::Spelled(ways) = ask(10, Ask::Spell, Detail::Color { rgba: [7, 0, 0, 255], span: over }) else { panic!("no way") };
        assert_eq!(ways, ["C(7)", "edit"]);
        handle.shutdown();
    }

    /// What a server announces once it is running is asked of it from then on,
    /// and what it takes back is not.
    #[test]
    fn what_a_server_announces_late_is_used() {
        const LATE: &str = r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'codeLensProvider': {'resolveProvider': True},
            'completionProvider': {'triggerCharacters': ['.'], 'resolveProvider': True},
            'executeCommandProvider': {'commands': ['go']},
            'semanticTokensProvider': {'legend': {'tokenTypes': ['class'], 'tokenModifiers': []}, 'full': True}}}})
    elif method == 'textDocument/didOpen':
        uri = params['textDocument']['uri']
        send({'id': 'r', 'method': 'client/registerCapability', 'params': {'registrations': [
            {'id': '1', 'method': 'textDocument/selectionRange'},
            {'id': '2', 'method': 'textDocument/completion', 'registerOptions': {'triggerCharacters': [':']}},
            {'id': '3', 'method': 'workspace/didChangeWatchedFiles', 'registerOptions': {}}]}})
    elif method == 'textDocument/selectionRange':
        send({'id': id, 'result': [{'range': ranged(0, at['character'], 9), 'parent': {'range': ranged(0, 0, 9)}} for at in params['positions']]})
        send({'id': 'u', 'method': 'client/unregisterCapability', 'params': {'unregisterations': [{'id': '1', 'method': 'textDocument/selectionRange'}]}})
    elif method == 'textDocument/completion':
        send({'id': id, 'result': [{'label': 'told', 'documentation': 'here'}, {'label': 'asked', 'data': 1}]})
    elif method == 'completionItem/resolve':
        send({'id': id, 'result': dict(params, detail='fn asked()', documentation={'kind': 'markdown', 'value': 'late'})})
    elif method == 'textDocument/codeLens':
        send({'id': id, 'result': [{'range': ranged(5, 0, 1), 'data': 1}, {'range': ranged(6, 0, 1), 'data': 2}]})
    elif method == 'codeLens/resolve':
        if params['data'] == 2: send({'id': id, 'error': {'code': 1, 'message': 'no'}})
        else: send({'id': id, 'result': dict(params, command={'title': '2 references', 'command': 'editor.action.showReferences',
            'arguments': [uri, {'line': 5, 'character': 0}, [{'uri': uri, 'range': ranged(8, 0, 1)}]]})})
    elif method == 'textDocument/semanticTokens/full':
        pulls += 1
        send({'id': id, 'result': {'data': [pulls, 0, 2, 0, 0, 8, 0, 2, 0, 0]}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        let body = answering(LATE);
        let Some((handle, dir, wait)) = stand_in(Language::Cpp, "murci-lsp-late", &body) else { return };
        let path = dir.with_file_name("x.cpp");
        handle.did_open(to(None), path.clone(), Language::Cpp, 1, Rope::from_str("a bcdefgh\n"));
        let able = |widen: bool| match wait(20_000, &|a| matches!(a, Action::LspAble { able, .. } if able.widen == widen)) {
            Some(Action::LspAble { able, .. }) => able,
            _ => panic!("never said: {widen}"),
        };
        assert_eq!(able(false).complete, ['.']);
        assert_eq!(able(true).complete, ['.', ':'], "on top of what it said first");

        let answer = |request: u64| match wait(10_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request)) {
            Some(Action::LspReply { reply, .. }) => reply,
            _ => panic!("no answer to {request}"),
        };
        let ask = |request, kind, detail| {
            handle.query(request, kind, path.clone(), to(None), 0, 4, detail, None);
            answer(request)
        };
        let LspReply::Holding(spans) = ask(1, Ask::Widen, Detail::Places(vec![(0, 2), (0, 4)])) else { panic!("nothing holds it") };
        assert_eq!(spans.iter().map(|span| span.character).collect::<Vec<_>>(), [0, 2, 4], "every chain, each link once");
        able(false);
        assert!(matches!(ask(2, Ask::Widen, Detail::Places(vec![(0, 2)])), LspReply::Failed(_)), "taken back");

        let LspReply::Completions { items, .. } = ask(3, Ask::Complete, Detail::None) else { panic!("no list") };
        assert!(items[0].documented && !items[0].resolvable && items[1].resolvable);
        let described = |request, index| {
            handle.resolve(request, Ask::Describe, 3, index, path.clone(), to(None));
            match answer(request) {
                LspReply::Described(said) => said,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(described(4, 0), "here");
        assert_eq!(described(5, 1), "```\nfn asked()\n```\n\nlate");

        let LspReply::Actions(lenses) = ask(6, Ask::Lenses, Detail::None) else { panic!("no lenses") };
        assert_eq!(lenses.iter().map(|lens| lens.title.as_str()).collect::<Vec<_>>(), ["2 references"]);
        handle.invoke(7, 6, 0, false, path.clone(), to(None), None);
        let shown = answer(7);
        assert!(matches!(&shown, LspReply::Locations(places) if places[0].line == 8), "{shown:?}");

        // One file's names are asked about once, however far it is scrolled.
        let lines = |line, end_line| Detail::Run(Span { line, character: 0, end_line, end_character: 0 });
        let on = |request, detail| match ask(request, Ask::Tokens, detail) {
            LspReply::Tokens(tokens) => tokens.iter().map(|token| token.line).collect::<Vec<_>>(),
            other => panic!("{other:?}"),
        };
        assert_eq!(on(8, lines(0, 3)), [1]);
        assert_eq!(on(9, lines(5, 20)), [9], "of the same answer");
        handle.did_change(path.clone(), to(None), 2, Rope::from_str("b\n"), None);
        assert_eq!(on(10, lines(0, 3)), [2], "and again once the text is another");
        handle.shutdown();
    }

    /// A server is started off the worker, and what is said to it meanwhile is
    /// kept for it in order; its arguments changed, it is another server.
    #[test]
    fn what_is_asked_while_a_server_starts_reaches_it_and_new_arguments_start_another() {
        let body = FAKE_SERVER
            .replace("while True:\n    msg = read()", "import time; time.sleep(0.3)\nopened, args = 0, len(sys.argv)\nwhile True:\n    msg = read()")
            .replace("    if method == 'initialize':", "    if method == 'textDocument/didOpen': opened += 1\n    if method == 'initialize':")
            .replace("'```lua\\nfunction f()\\n```'", "'opened %d args %d' % (opened, args)");
        let Some((handle, path, wait)) = stand_in(Language::CSharp, "murci-lsp-held", &body) else { return };
        let hover = |request, want: &str| {
            handle.query(request, Ask::Hover, path.clone(), to(None), 0, 0, Detail::None, None);
            let reply = wait(20_000, &|action| matches!(action, Action::LspReply { request: r, .. } if *r == request));
            let Some(Action::LspReply { reply: LspReply::Hover(said), .. }) = reply else { panic!("no answer: {want}") };
            assert!(said.contains(want), "{want}: {said}");
        };
        handle.did_open(to(None), path.clone(), Language::CSharp, 1, Rope::from_str("x\n"));
        hover(1, "opened 1 args 1");

        let script = path.with_file_name("server.py").display().to_string();
        tell(&handle, said(Language::CSharp, "stand-in", &[&script, "more"]));
        wait(20_000, &|action| matches!(action, Action::LspNotOpened { .. } | Action::LspServerLost { .. })).expect("its files handed back");
        handle.did_open(to(None), path.clone(), Language::CSharp, 2, Rope::from_str("x\n"));
        hover(2, "opened 1 args 2");
    }

    /// Two languages with one server between them, and another chosen for one:
    /// the other's is left as it was.
    #[test]
    fn choosing_for_one_language_leaves_the_others_server_alone() {
        let registry = Registry::default();
        let key = |registry: &Registry, language| registry.key(language, None).expect("a server");
        let chosen = Registry::of(&crate::user::lsp::Lsp {
            chosen: [("javascript".to_string(), vec!["typescript-language-server".to_string()])].into(),
            ..Default::default()
        });
        assert_eq!(key(&registry, Language::JavaScript), key(&registry, Language::TypeScript));
        assert_eq!(key(&chosen, Language::TypeScript), key(&registry, Language::TypeScript));
        assert_ne!(key(&chosen, Language::JavaScript), key(&chosen, Language::TypeScript));
    }

    /// Settings arrive with the first file, and settle once it is running.
    #[test]
    fn a_server_started_under_the_settings_is_not_started_again_for_them() {
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-as-said", FAKE_SERVER) else { return };
        let script = path.with_file_name("server.py").display().to_string();
        let limited = |server_memory_percent| tell(&handle, crate::user::lsp::Lsp { server_memory_percent, ..said(Language::Html, "stand-in", &[&script]) });
        limited(0);
        handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("x\n"));
        assert!(wait(1_500, &|a| matches!(a, Action::LspServerLost { .. })).is_none(), "started again");
        limited(90);
        assert!(wait(10_000, &|a| matches!(a, Action::LspServerLost { .. })).is_some(), "left under the old limit");
        handle.shutdown();
    }

    /// Several questions sharing one silence are one silence, and a wait cut
    /// short by whoever asked is none: neither gets a server killed.
    #[test]
    fn a_slow_server_is_not_a_wedged_one() {
        let mute = FAKE_SERVER.replace("elif method == 'textDocument/hover':", "elif method in ('never', 'textDocument/inlayHint'): pass\n    elif method == 'never':").replace("'capabilities': {}", "'capabilities': {'inlayHintProvider': True}");
        let Some((handle, path, wait)) = stand_in(Language::Css, "murci-lsp-slow", &mute) else { return };
        let ask = |request, kind, patience| {
            handle.query(request, kind, path.clone(), to(None), 0, 0, Detail::None, patience);
        };
        handle.did_open(to(None), path.clone(), Language::Css, 1, Rope::from_str("a\n"));
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        for request in 0..4 {
            ask(request, Ask::Format, Some(Duration::from_millis(50)));
            wait(5_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request)).expect("given up on");
        }
        let script = path.with_file_name("server.py").display().to_string();
        tell(&handle, crate::user::lsp::Lsp { answer_timeout_ms: 300, ..super::tests::said(Language::Css, "stand-in", &[&script]) });
        for (request, kind) in [(10, Ask::Hover), (11, Ask::Occurrences), (12, Ask::Definition), (13, Ask::References)] {
            ask(request, kind, None);
        }
        // What is drawn is asked for with nobody there, however often.
        for request in 14..15 + u64::from(MAX_SILENT) {
            ask(request, Ask::Hints, None);
            let again = wait(5_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request));
            assert!(matches!(again, Some(Action::LspReply { reply: LspReply::AskAgain, .. })), "{request}");
        }
        let killed = wait(1_000, &|a| matches!(a, Action::LspServerLost { .. }));
        assert!(killed.is_none(), "killed over one pause");
        // One silence after another is a server that has stopped.
        for request in 20..20 + u64::from(MAX_SILENT) {
            ask(request, Ask::Hover, None);
            wait(5_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request));
        }
        assert!(wait(5_000, &|a| matches!(a, Action::LspServerLost { .. })).is_some(), "never given up on");
        handle.shutdown();
    }

    /// What a server dies of is not asked of the next one, however often it is
    /// wanted, and everything else is: called off or not, and in that file only.
    #[test]
    fn what_kills_a_server_is_dropped_and_the_rest_goes_on() {
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // It dies of hints about `x`, a moment after it is asked for them.
        let body = FAKE_SERVER.replace("    elif method == 'textDocument/hover':", concat!(
            "    elif method == 'textDocument/inlayHint':\n",
            "        if msg['params']['textDocument']['uri'].endswith('x'): import time; time.sleep(0.3); sys.exit(1)\n",
            "        send({'jsonrpc': '2.0', 'id': id, 'result': []})\n",
            "    elif method == 'textDocument/hover':",
        )).replace("'capabilities': {}", "'capabilities': {'inlayHintProvider': True}");
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-fatal", &body) else { return };
        let run = |line| Detail::Run(Span { line, character: 0, end_line: line + 1, end_character: 0 });
        let ask = |request, kind, path: &PathBuf, detail| handle.query(request, kind, path.clone(), to(None), 0, 0, detail, None);
        let reply = |request| match wait(10_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request)) {
            Some(Action::LspReply { reply, .. }) => reply,
            _ => panic!("{request} was never answered"),
        };
        let other = path.with_file_name("other");
        let open = || {
            for path in [&path, &other] {
                handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("a\nb\n"));
            }
        };
        open();
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        ask(1, Ask::Hints, &path, run(0));
        handle.cancel(1);
        ask(2, Ask::Hover, &path, Detail::None);
        assert!(matches!(reply(2), LspReply::Failed(_)), "it went down with the server");
        let Some(Action::LspSaid { text, .. }) = wait(5_000, &|a| matches!(a, Action::LspSaid { .. })) else { panic!("nothing said") };
        assert!(text.contains("inlay hints of x"), "{text}");
        open();
        for round in 0..u64::from(MAX_CRASHES) + 2 {
            ask(10 + 2 * round, Ask::Hints, &path, run(round as usize));
            assert!(matches!(reply(10 + 2 * round), LspReply::Failed(why) if why.contains("died of this")));
            ask(11 + 2 * round, Ask::Hover, &path, Detail::None);
            assert!(matches!(reply(11 + 2 * round), LspReply::Hover(_)), "the rest is not answered");
        }
        ask(50, Ask::Hints, &other, run(0));
        assert!(matches!(reply(50), LspReply::Hints(_)), "another file lost its hints");
        // Opened again, it is asked again.
        handle.did_close(path.clone(), to(None));
        open();
        ask(60, Ask::Hints, &path, run(0));
        assert!(matches!(reply(60), LspReply::Failed(why) if !why.contains("died of this")));
        handle.shutdown();
    }

    /// `typescript-language-server` outlives the process that knows anything,
    /// and says so only in its log.
    #[test]
    fn a_server_without_its_compiler_is_a_server_that_ended() {
        let logged = "[lspserver] [tsclient] [tsserver] Exited. Code: null. Signal: SIGABRT";
        assert!(typescript::lost_its_compiler("typescript-language-server", logged));
        assert!(!typescript::lost_its_compiler("other", logged));
        assert!(!typescript::lost_its_compiler("typescript-language-server", "[tsserver] Started"));
        assert!(typescript::why_lost("FATAL ERROR: JavaScript heap out of memory").contains("maxTsServerMemory"));
    }

    /// An announcement made to a server that has been given up on is not taken,
    /// and says so: taken for made, the edits after it would go to a later
    /// process on top of what the disk holds.
    #[test]
    fn an_announcement_nobody_takes_is_said() {
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((handle, path, wait)) = stand_in(Language::Html, "murci-lsp-dying", "exit(1)\n") else { return };
        let open = || handle.did_open(to(None), path.clone(), Language::Html, 1, Rope::from_str("a\n"));
        for _ in 0..=MAX_CRASHES {
            open();
            wait(10_000, &|a| matches!(a, Action::LspServerLost { .. })).expect("it died");
        }
        open();
        assert!(wait(5_000, &|a| matches!(a, Action::LspNotOpened { path: at, .. } if *at == path)).is_some());
        handle.shutdown();
    }

    /// The server of a project inside a folder on show outlives its last file
    /// for a while, and not for good.
    #[test]
    fn a_projects_server_goes_a_while_after_its_last_file() {
        let Some((handle, path, wait)) = stand_in(Language::Json, "murci-lsp-idle", FAKE_SERVER) else { return };
        let root = path.parent().expect("in a folder").to_path_buf();
        let folder = root.parent().expect("in a folder").to_path_buf();
        let declare = |open: bool| {
            let shown = Some(folder.clone());
            handle.roots(if open { vec![shown, Some(root.clone())] } else { vec![shown] }, vec![folder.clone()]);
        };
        declare(true);
        handle.did_open(to(Some(root.clone())), path.clone(), Language::Json, 1, Rope::from_str("{}\n"));
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        let ended = |a: &Action| matches!(a, Action::LspProcessEnded(_));
        assert!(wait(2_500, &ended).is_none(), "gone with its file open");
        handle.did_close(path.clone(), to(Some(root.clone())));
        declare(false);
        assert!(wait(1_000, &ended).is_none(), "gone with its last file");
        assert!(wait(10_000, &ended).is_some(), "kept for a project nobody is in");
        assert!(wait(1_000, &|a| matches!(a, Action::LspRetired((_, of)) if *of == Some(root.clone()))).is_some());
        // And back when a file of it is.
        declare(true);
        handle.did_open(to(Some(root)), path, Language::Json, 1, Rope::from_str("{}\n"));
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs again");
        handle.shutdown();
    }

    /// A server told to go is let answer before it hears `exit`, and is not
    /// told a file it never had is closed.
    #[test]
    fn a_server_is_let_go_of_in_order() {
        let told = crate::testing::temp_root().join("murci-lsp-leaving").join("told");
        let body = FAKE_SERVER
            .replace("    msg = read()\n", &format!("    msg = read()\n    open({:?}, 'a').write(msg.get('method', '?') + ' ')\n", told.display().to_string()))
            .replace("elif method == 'shutdown':", "elif method == 'exit': exit()\n    elif method == 'shutdown':\n        import time; time.sleep(0.2)\n        open(TOLD, 'a').write('answered ')")
            .replace("TOLD", &format!("{:?}", told.display().to_string()));
        let Some((handle, path, wait)) = stand_in(Language::Bash, "murci-lsp-leaving", &body) else { return };
        crate::workers::delete::file(&told).ok();
        handle.did_open(to(None), path.clone(), Language::Bash, 1, Rope::from_str("{}\n"));
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        handle.did_close(path.with_file_name("never-opened"), to(None));
        handle.server(ServerOp::Stop, to(None));
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let mut heard = String::new();
        while !heard.contains("exit") && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
            heard = std::fs::read_to_string(&told).unwrap_or_default();
        }
        handle.shutdown();
        assert!(heard.ends_with("shutdown answered exit "), "{heard}");
        assert!(!heard.contains("didClose"), "{heard}");
    }

    /// A server hears of the files its filters name, and of a folder where it
    /// asked for folders.
    #[test]
    fn file_notices_go_by_the_servers_own_filters() {
        let caps = json!({ "workspace": { "fileOperations": {
            "didCreate": { "filters": [
                { "scheme": "file", "pattern": { "glob": "**/*.{ts,js}", "matches": "file" } },
                { "pattern": { "glob": "**/LIB/*", "matches": "folder", "options": { "ignoreCase": true } } },
                { "scheme": "untitled", "pattern": { "glob": "**" } },
            ] },
            "didDelete": { "filters": [] },
            "willRename": { "filters": [{ "pattern": { "glob": "**", "matches": "folder" } }] },
        } } });
        let hears = |operation: &str, path: &str| hears_of(&caps, operation, Path::new(path));
        assert!(hears("didCreate", "/p/src/a.ts"));
        assert!(!hears("didCreate", "/p/src/a.css"));
        assert!(hears("didCreate", "/p/lib/folder"));
        assert!(!hears("didCreate", "/p/lib/file.txt"), "not a folder");
        assert!(hears("willRename", "/p/lib/v1.2"), "a folder with a dot in its name");
        assert!(!hears("didCreate", "/p/lib/deep/folder"), "a star stays within its folder");
        assert!(!hears("didDelete", "/p/src/a.ts") && !hears("didRename", "/p/src/a.ts"));
    }

    #[test]
    fn colours_that_changed_are_put_into_those_there_were() {
        let before: Vec<u32> = (0..10).collect();
        let after = |edits: Value| token_numbers(&json!({ "edits": edits }), &before);
        assert_eq!(after(json!([])).as_ref(), Some(&before));
        let two = json!([{ "start": 8, "deleteCount": 1, "data": [80, 81] }, { "start": 0, "deleteCount": 2 }]);
        assert_eq!(after(two), Some(vec![2, 3, 4, 5, 6, 7, 80, 81, 9]), "each a place in what there was");
        assert_eq!(after(json!([{ "start": 9, "deleteCount": 5 }])), None, "past the end of it");
        assert_eq!(after(json!([{ "start": 0, "deleteCount": 4 }, { "start": 2, "deleteCount": 1 }])), None, "over one another");
        assert_eq!(token_numbers(&json!({ "data": [1, 2] }), &before), Some(vec![1, 2]), "all of them again");
    }

    /// One that answers about files it was told of has each lent to it in turn,
    /// and what is different in a file's colours is all it is asked for.
    #[test]
    fn a_project_is_looked_through_and_colours_are_kept_up() {
        const CHECKER: &str = r#"
    if method == 'initialize':
        said = {}
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'diagnosticProvider': {'workspaceDiagnostics': False},
            'semanticTokensProvider': {'legend': {'tokenTypes': ['class'], 'tokenModifiers': []}, 'full': {'delta': True}}}}})
    elif method == 'textDocument/didOpen':
        said[params['textDocument']['uri']] = params['textDocument']['text']
    elif method == 'textDocument/didClose':
        uri = params['textDocument']['uri']
        said.pop(uri)
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': uri, 'diagnostics': []}})
    elif method == 'textDocument/diagnostic':
        uri = params['textDocument']['uri']
        text = said.get(uri, '')
        if text == 'refuse': send({'id': id, 'error': {'code': 1, 'message': 'no'}})
        elif text != 'hang': send({'id': id, 'result': {'kind': 'full', 'items': [
            {'range': ranged(0, 0, 1), 'message': '%s of %d' % (text, len(said))}] if text != 'fine' else []}})
    elif method == 'textDocument/semanticTokens/full':
        send({'id': id, 'result': {'resultId': 'one', 'data': [0, 0, 2, 0, 0, 1, 0, 2, 0, 0]}})
    elif method == 'textDocument/semanticTokens/full/delta':
        if params['previousResultId'] == 'one':
            send({'id': id, 'result': {'resultId': 'two', 'edits': [{'start': 7, 'deleteCount': 1, 'data': [5]}]}})
        else: send({'id': id, 'error': {'code': 1, 'message': 'who?'}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        let body = answering(CHECKER);
        let Some((handle, dir, wait)) = stand_in(Language::Python, "murci-lsp-checker", &body) else { return };
        let root = dir.with_file_name("project");
        std::fs::create_dir_all(root.join("skipped")).unwrap();
        for (name, text) in [("open.py", "open"), ("bad.py", "bad"), ("fine.py", "fine"), ("refuse.py", "refuse"), ("other.txt", "x"), ("skipped/no.py", "no")] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let (path, home) = (root.join("open.py"), Some(root.clone()));
        handle.did_open(to(home.clone()), path.clone(), Language::Python, 1, Rope::from_str("open"));
        let able = wait(20_000, &|a| matches!(a, Action::LspAble { .. }));
        assert!(matches!(able, Some(Action::LspAble { able, .. }) if able.check));

        let run = || {
            handle.check(path.clone(), to(home.clone()), vec!["skipped".into()]);
            let heard = std::cell::RefCell::new(Vec::new());
            let over = wait(20_000, &|a| {
                if let Action::Diagnostics { path, items, said: crate::state::document::Channel::Pushed, .. } = a {
                    heard.borrow_mut().push((path.file_name().unwrap().to_owned(), items.iter().map(|item| item.message.clone()).collect::<Vec<_>>()));
                }
                matches!(a, Action::ProjectChecked { checking: Checking::Over(_), .. })
            });
            let Some(Action::ProjectChecked { checking: Checking::Over(ended), .. }) = over else { panic!("it never ended") };
            (ended, heard.into_inner())
        };
        let (ended, heard) = run();
        assert_eq!(ended, Ended::Whole { missed: 1 });
        assert_eq!(heard, [("bad.py".into(), vec!["bad of 2".to_string()])], "one lent at a time, and closing it takes nothing back");
        assert_eq!(run().0, Ended::Whole { missed: 1 }, "and again");

        std::fs::write(root.join("bad.py"), "hang").unwrap();
        handle.check(path.clone(), to(home.clone()), Vec::new());
        std::thread::sleep(Duration::from_millis(300));
        handle.uncheck(to(home.clone()));
        assert!(matches!(
            wait(10_000, &|a| matches!(a, Action::ProjectChecked { checking: Checking::Over(_), .. })),
            Some(Action::ProjectChecked { checking: Checking::Over(Ended::Stopped), .. })
        ));

        let lines = Span { line: 0, character: 0, end_line: 9, end_character: 0 };
        let ask = |request: u64| {
            handle.query(request, Ask::Tokens, path.clone(), to(home.clone()), 0, 0, Detail::Run(lines), None);
            match wait(10_000, &|a| matches!(a, Action::LspReply { request: r, .. } if *r == request)) {
                Some(Action::LspReply { reply, .. }) => reply,
                _ => panic!("no answer to {request}"),
            }
        };
        let change = |version| handle.did_change(path.clone(), to(home.clone()), version, Rope::from_str("open"), None);
        let lengths = |reply| match reply {
            LspReply::Tokens(tokens) => tokens.iter().map(|token| token.length).collect::<Vec<_>>(),
            _ => panic!("no colours"),
        };
        assert_eq!(lengths(ask(1)), [2, 2]);
        change(2);
        assert_eq!(lengths(ask(2)), [2, 5], "put together from what changed");
        change(3);
        assert!(matches!(ask(3), LspReply::AskAgain), "it lost track");
        assert_eq!(lengths(ask(4)), [2, 2], "so all of them are asked for");
        handle.shutdown();
    }

    /// Vue's server asks TypeScript's by way of us, and is told what that said,
    /// or that it is gone.
    #[test]
    fn what_vue_asks_of_typescript_is_answered() {
        const BOTH: &str = r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'executeCommandProvider': {'commands': ['typescript.tsserverRequest']}}}})
    elif method == 'textDocument/didOpen' and sys.argv[1] == 'vue':
        uri = params['textDocument']['uri']
        send({'method': 'tsserver/request', 'params': [[7, '_vue:projectInfo', {'file': 'a'}]]})
    elif method == 'workspace/executeCommand':
        if sys.argv[1] == 'dying': sys.exit(1)
        send({'id': id, 'result': {'body': params['arguments']}})
    elif method == 'tsserver/response':
        send({'method': 'textDocument/publishDiagnostics', 'params': {'uri': uri, 'diagnostics': [{'range': ranged(0, 0, 1), 'message': json.dumps(params)}]}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        if Command::new("python3").arg("-V").output().is_err() {
            return;
        }
        for (typescript, said) in [("typescript", r#"[[7, ["_vue:projectInfo", {"file": "a"}]]]"#), ("dying", "[[7, null]]")] {
            assert_eq!(told_to_vue(&answering(BOTH), typescript).as_deref(), Some(said), "{typescript}");
        }
    }

    /// What Vue's server is told of its question, with these for servers.
    fn told_to_vue(script_text: &str, mode: &str) -> Option<String> {
        let dir = crate::testing::temp_root().join(format!("murci-lsp-vue-{mode}"));
        std::fs::create_dir_all(&dir).expect("a folder");
        let script = dir.join("server.py");
        std::fs::write(&script, script_text).expect("a script");
        let (vue, typescript) = ("vue-language-server", "typescript-language-server");
        let mut config = said(Language::Vue, vue, &[&script.to_string_lossy(), "vue"]);
        config.servers.extend(said(Language::Vue, typescript, &[&script.to_string_lossy(), mode]).servers);
        config.chosen.insert("vue".into(), vec![vue.into(), typescript.into()]);
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        tell(&handle, config);
        // Either may be there first.
        for server in [vue, typescript] {
            handle.did_open((server.into(), None), dir.join("a.vue"), Language::Vue, 1, Rope::from_str("a\n"));
        }
        let until = std::time::Instant::now() + Duration::from_secs(20);
        let said = std::iter::from_fn(|| rx.recv_deadline(until).ok()).find_map(|action| match action {
            Action::Diagnostics { items, .. } => items.first().map(|item| item.message.clone()),
            _ => None,
        });
        handle.shutdown();
        said
    }

    /// What does not parse in a file is told of though the rest of the answer
    /// about it never came.
    #[test]
    fn a_file_half_checked_keeps_the_half() {
        const HALVES: &str = r#"
    if method == 'initialize':
        send({'id': id, 'result': {'capabilities': {'textDocumentSync': 2, 'executeCommandProvider': {'commands': ['typescript.tsserverRequest']}}}})
    elif method == 'workspace/executeCommand':
        what, about = params['arguments'][0], params['arguments'][1]
        if what == 'projectInfo': send({'id': id, 'result': {'body': {'fileNames': [about['file'].replace('open', 'half')]}}})
        elif what.startswith('syntactic'): send({'id': id, 'result': {'body': [{'start': {'line': 1, 'offset': 1}, 'end': {'line': 1, 'offset': 2}, 'text': 'half', 'category': 'error'}]}})
        else: send({'id': id, 'error': {'code': 1, 'message': 'no'}})
    elif method == 'shutdown':
        send({'id': id, 'result': None})
"#;
        let body = answering(HALVES);
        let _alone = HTML.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((handle, dir, wait)) = stand_in(Language::Html, "murci-lsp-halves", &body) else { return };
        let home = dir.parent().map(Path::to_path_buf);
        let path = dir.with_file_name("open.html");
        handle.did_open(to(home.clone()), path.clone(), Language::Html, 1, Rope::from_str("a"));
        wait(10_000, &|a| matches!(a, Action::LspStatusChanged { status: LspStatus::Running(_), .. })).expect("it runs");
        handle.check(path, to(home), Vec::new());
        let said = wait(10_000, &|a| matches!(a, Action::Diagnostics { .. } | Action::ProjectChecked { checking: Checking::Over(_), .. }));
        let Some(Action::Diagnostics { path, items, .. }) = said else { panic!("nothing was said of it") };
        assert_eq!((path.file_name().and_then(|name| name.to_str()), items[0].message.as_str()), (Some("half.html"), "half"));
        let over = wait(10_000, &|a| matches!(a, Action::ProjectChecked { checking: Checking::Over(_), .. }));
        assert!(matches!(over, Some(Action::ProjectChecked { checking: Checking::Over(Ended::Whole { missed: 1 }), .. })));
        handle.shutdown();
    }
}
