//! `lsp.json`: what the language server is asked, and how its answers are
//! shown.
//!
//! A file of its own because the questions are its own. Which server runs for
//! which language is worked out from what is installed (`workers::lsp`), and
//! everything a person might want to say about the *asking* was scattered:
//! how long the pointer has to rest before a word is asked about, whether the
//! code in an answer is run through that language's formatter, and how wide it
//! is told to make it. None of those are about how the editor behaves — they
//! are about one thing the editor talks to.
//!
//! The hover delay in particular used to be shared with the prose checker's
//! report, which was a mistake twice over: the report is a click now and has
//! no wait at all, and even when it did, one number for two different boxes
//! meant neither could be tuned without moving the other.
//!
//! Like every other file in the user folder it is JSON with comments, and the
//! built-in file is produced by `crate::user::documented` so that the line
//! above each entry saying what it does cannot drift from the code.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LSP: &str = "settings/lsp.json";
pub const DEFAULT_LSP: &str = include_str!("../../assets/settings/lsp.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lsp {
    /// How long the pointer has to rest on a word before the server is asked
    /// what it is, in milliseconds. `0` turns the hover off and nothing else
    /// changes: the chord still asks.
    ///
    /// A hover is a round trip to another process, so this is the difference
    /// between asking about the word you stopped on and asking about every
    /// word you passed over on the way there.
    pub hover_delay_ms: u64,
    /// How long the caret has to sit in a name before the server is asked
    /// where else in the file that name is used, in milliseconds. `0` turns
    /// the underlines off entirely.
    ///
    /// Shorter than the hover on purpose: nothing opens, nothing covers the
    /// text, and what appears is a dim line under the other places the thing
    /// you are standing in appears. Long enough, still, that walking the caret
    /// through a line with the arrow keys asks about the word you stopped in
    /// rather than every word you passed through.
    pub occurrence_delay_ms: u64,
    /// Whether a list of what could be typed opens on its own while you type,
    /// rather than only when it is asked for by name.
    ///
    /// Off does not take anything away: the chord still opens the list, and
    /// everything about it works the same. What it turns off is the *asking* —
    /// a round trip on the character that starts a word, and another on every
    /// character the server calls a trigger.
    pub complete_while_typing: bool,
    /// How many characters of a word have to be typed before that list opens
    /// on its own. The characters the server asked to be told about — `.`,
    /// `::` — ignore this and open it at once, which is the point of their
    /// being triggers.
    ///
    /// Below two, a list opens on the first letter of every word in every
    /// comment; much above three it opens once the word is nearly typed, which
    /// is after it would have been any use.
    pub complete_after_chars: usize,
    /// Where typing a word opens the list on its own, as a scope selector:
    /// `source - comment - string`. Empty is everywhere.
    pub complete_selector: String,
    /// More characters that open the list at once, each where its selector
    /// matches: what a server does not call a trigger but a language wants.
    pub complete_triggers: Vec<CompleteTrigger>,
    /// Whether typing one of the characters a server says ends a name accepts
    /// the selected row first: `.` after half of `document` is `document.`.
    /// Off, because it is a name nobody pressed a key for.
    pub complete_on_characters: bool,
    /// Whether what the server says about the row picked is read beside the
    /// list. It is asked about one row, once the pick has rested on it.
    pub complete_documentation: bool,
    /// Columns code in an answer is broken to.
    pub popup_code_width: usize,
    /// How long a question may go unanswered before the editor says so, in
    /// milliseconds. `0` waits forever.
    ///
    /// A server that stops answering is the one failure that used to be
    /// invisible: nothing dies, nothing is reported, and the status line says
    /// "hover…" until something else overwrites it. After this the question is
    /// given up on, and a server that has left three in a row unanswered is
    /// treated as wedged — killed and started again, with the open files
    /// announced to its replacement.
    ///
    /// Generous by default: a cold rust-analyzer indexing a large project
    /// really does take that long to say anything.
    pub answer_timeout_ms: u64,
    /// Whether the call you are typing inside shows itself as you type the
    /// arguments, rather than only when it is asked for by name.
    ///
    /// Off does not take anything away, exactly as with the completions: the
    /// chord still opens it. What it turns off is the round trip on the
    /// opening bracket and on every comma after it.
    pub signature_while_typing: bool,
    /// The average line length, in bytes, past which a file is taken for
    /// machine-written — a minified bundle — and never sent to a server.
    ///
    /// Average, not longest: one data URI in a hand-written file is not a
    /// reason to lose its server, and the average is the rope's two lengths,
    /// with nothing scanned. A bundle is in the thousands; prose written a
    /// paragraph to a line is in the hundreds. tsserver handed a 600 KB Vite
    /// bundle grew past 7 GB and was killed by the kernel.
    pub generated_line_length: usize,
    /// The servers of each language, by the language's name in the protocol.
    /// One left out has whichever of those Murci knows is installed, the best
    /// first.
    #[serde(rename = "use")]
    pub chosen: BTreeMap<String, Vec<String>>,
    /// How much of the machine's memory one server may use, with what it
    /// starts, in percent. `0` is no limit. Past it the server is ended, where
    /// it would have had the kernel choose what to end.
    pub server_memory_percent: u8,
    /// What to say to each language server, by the name it is started under —
    /// `rust-analyzer`, `pylsp`, `typescript-language-server`.
    ///
    /// Everything above this line is about the *asking* and is the same
    /// whoever answers. This is the other half: the arguments a server is
    /// started with, what it is told at startup, and the settings it reads
    /// while it runs — none of which the editor can know, because each of them
    /// is a vocabulary invented by one server. So there is nothing here that
    /// names a server or a language: a person adds a key with the server's
    /// name on it and writes what that server's own documentation says.
    ///
    /// Keyed by the command rather than by the language because that is what
    /// the settings belong to — two languages sharing a server share its
    /// settings, and a language with three possible servers has three
    /// different vocabularies to write in.
    #[serde(deserialize_with = "over_the_defaults")]
    pub servers: BTreeMap<String, Server>,
}

/// What `lsp.json` says about one language server.
///
/// Every field is empty by default and an empty one changes nothing: a server
/// nobody has written a line about is started exactly as it was before this
/// existed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    /// The program to run, where that is not its name: for one Murci does not
    /// know, or a copy of its own.
    pub command: String,
    /// The arguments to start it with instead of the ones the editor knows —
    /// for a server whose defaults do not suit this machine. Empty leaves the
    /// editor's own, which for most of them is `--stdio` and nothing else.
    pub args: Vec<String>,
    /// Environment for it, on top of what it already needs.
    pub env: BTreeMap<String, String>,
    /// What it is told at startup (`initializationOptions`), in whatever shape
    /// that server documents. Read once, when it starts: a change here starts
    /// it again.
    pub initialization_options: Value,
    /// What it is configured with while it runs. Pushed at it once it is
    /// listening and answered whenever it asks — a server asking for a section
    /// of it (`rust-analyzer.cargo`) is given the dotted path into this, with
    /// its own name at the front optional.
    ///
    /// Unlike the options above, a change here reaches a server that is
    /// already running.
    pub settings: Value,
}

impl Server {
    /// Whether this starts a server the same way: what else there is reaches
    /// one that is running.
    pub fn starts_as(&self, other: &Server) -> bool {
        (&self.args, &self.env, &self.initialization_options) == (&other.args, &other.env, &other.initialization_options)
    }
}

/// Characters that open the completion list where a selector matches.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompleteTrigger {
    pub selector: String,
    pub characters: String,
}

/// Whether a scope stack, outermost first, is one `selector` names. An empty
/// selector names everything, and so does one that does not parse: a typo
/// must not switch completion off.
pub fn scope_matches(selector: &str, scopes: &[String]) -> bool {
    use std::str::FromStr;
    if selector.trim().is_empty() {
        return true;
    }
    let Ok(selectors) = syntect::highlighting::ScopeSelectors::from_str(selector) else {
        return true;
    };
    let Ok(stack) = syntect::parsing::ScopeStack::from_str(&scopes.join(" ")) else {
        return true;
    };
    selectors.does_match(stack.as_slice()).is_some()
}

impl Default for Lsp {
    fn default() -> Lsp {
        Lsp {
            hover_delay_ms: 450,
            occurrence_delay_ms: 250,
            complete_while_typing: true,
            complete_after_chars: 2,
            complete_selector: String::new(),
            complete_triggers: Vec::new(),
            complete_on_characters: false,
            complete_documentation: true,
            popup_code_width: 60,
            answer_timeout_ms: 30_000,
            signature_while_typing: true,
            generated_line_length: GENERATED_LINE,
            chosen: BTreeMap::new(),
            server_memory_percent: 90,
            servers: default_servers(),
        }
    }
}

/// What a file says of some servers, over what is said of them all without it:
/// one it leaves out keeps its answers, and so does a field.
fn over_the_defaults<'de, D: serde::Deserializer<'de>>(from: D) -> Result<BTreeMap<String, Server>, D::Error> {
    let mut servers = default_servers();
    for (name, mut said) in BTreeMap::<String, Server>::deserialize(from)? {
        let kept = servers.remove(&name).unwrap_or_default();
        for (field, kept) in [(&mut said.initialization_options, kept.initialization_options), (&mut said.settings, kept.settings)] {
            if field.is_null() {
                *field = kept;
            }
        }
        servers.insert(name, said);
    }
    Ok(servers)
}

/// The servers the template ships something to say about.
///
/// tsserver's memory is here because the editor has been bitten by it: left to
/// itself on a big enough project tsserver decides it may use all the memory
/// there is and node aborts, which looks from out here like a server that
/// crashes whenever the project gets interesting. The ceiling stays well under
/// the machine, though: past free memory the kernel kills, after swapping the
/// desktop to a halt, before node ever reaches it. Everything else starts with
/// nothing said about it, which is what "the server's defaults" means.
///
/// Nor its second tsserver, which answers while a big project loads and holds
/// that project again for as long as it is open.
fn default_servers() -> BTreeMap<String, Server> {
    // Every one of these is off until said otherwise.
    let hints = serde_json::json!({ "inlayHints": {
        "includeInlayVariableTypeHints": true,
        "includeInlayFunctionLikeReturnTypeHints": true,
    } });
    // The same hints of the others that keep them to themselves: types nobody
    // wrote, and no names of parameters.
    let go = serde_json::json!({ "hints": { "assignVariableTypes": true, "rangeVariableTypes": true }, "semanticTokens": true });
    let lua = serde_json::json!({ "Lua": { "hint": {
        "enable": true,
        "setType": true,
        "paramName": "Disable",
        "arrayIndex": "Disable",
        "semicolon": "Disable",
    } } });
    let java = serde_json::json!({ "java": { "inlayHints": {
        "variableTypes": { "enabled": true },
        "parameterNames": { "enabled": "none" },
    } } });
    // Asked to format or it says that it cannot.
    let formats = serde_json::json!({ "provideFormatter": true });
    // What the files every project has may say. Neither server knows of any by
    // itself, and both fetch those of the files that are opened.
    let schema = |name: &str| format!("https://www.schemastore.org/{name}.json");
    let at = |files: &[&str], url: String| serde_json::json!({ "fileMatch": files, "url": url });
    let described = |files: &[&str], name: &str| at(files, schema(name));
    let schemas = [
        described(&["package.json"], "package"),
        described(&["tsconfig.json", "tsconfig.*.json"], "tsconfig"),
        described(&["jsconfig.json", "jsconfig.*.json"], "jsconfig"),
        described(&[".eslintrc", ".eslintrc.json"], "eslintrc"),
        described(&[".prettierrc", ".prettierrc.json"], "prettierrc"),
        described(&[".babelrc", ".babelrc.json", "babel.config.json"], "babelrc"),
        at(&[".swcrc"], "https://swc.rs/schema.json".into()),
        at(&["composer.json"], "https://getcomposer.org/schema.json".into()),
        described(&["*.webmanifest"], "web-manifest-combined"),
    ];
    BTreeMap::from([
        (
            "vscode-json-language-server".to_string(),
            Server {
                initialization_options: formats.clone(),
                settings: serde_json::json!({ "json": { "validate": { "enable": true }, "schemas": schemas } }),
                ..Server::default()
            },
        ),
        (
            "taplo".to_string(),
            Server {
                settings: serde_json::json!({ "evenBetterToml": { "schema": {
                    "enabled": true,
                    // The one it would ask is written in a way it cannot read.
                    "catalogs": [],
                    "associations": {
                        ".*/Cargo\\.toml": schema("cargo"),
                        ".*/pyproject\\.toml": schema("pyproject"),
                    },
                } } }),
                ..Server::default()
            },
        ),
        // Each needs a TypeScript, and asks where there is one.
        ("astro-ls".to_string(), Server { initialization_options: serde_json::json!({ "typescript": { "tsdk": "{typescript}/lib" } }), ..Server::default() }),
        (
            "mdx-language-server".to_string(),
            Server { initialization_options: serde_json::json!({ "typescript": { "enabled": true, "tsdk": "{typescript}/lib" } }), ..Server::default() },
        ),
        // Off until told, and what else it asks for it has an answer to.
        ("vscode-eslint-language-server".to_string(), Server { settings: serde_json::json!({ "validate": "on" }), ..Server::default() }),
        // What it runs, which it does not know by itself.
        (
            "golangci-lint-langserver".to_string(),
            Server {
                initialization_options: serde_json::json!({
                    "command": ["golangci-lint", "run", "--output.json.path", "stdout", "--show-stats=false", "--issues-exit-code=1"],
                }),
                ..Server::default()
            },
        ),
        // Or it ends: it reads into this though nothing has to be in it.
        ("semgrep".to_string(), Server { initialization_options: serde_json::json!({ "scan": {} }), ..Server::default() }),
        // It says at the start whether it colours, so it is told by then.
        ("gopls".to_string(), Server { initialization_options: go, ..Server::default() }),
        ("lua-language-server".to_string(), Server { settings: lua, ..Server::default() }),
        ("jdtls".to_string(), Server { settings: java, ..Server::default() }),
        (
            "rust-analyzer".to_string(),
            Server {
                // Or a function is not found while a type has a name like it.
                initialization_options: serde_json::json!({ "workspace": { "symbol": { "search": { "kind": "all_symbols" } } } }),
                ..Server::default()
            },
        ),
        ("vscode-css-language-server".to_string(), Server { initialization_options: formats.clone(), ..Server::default() }),
        (
            "typescript-language-server".to_string(),
            Server {
                initialization_options: serde_json::json!({
                    "maxTsServerMemory": 4096,
                    "tsserver": { "useSyntaxServer": "never" },
                }),
                settings: serde_json::json!({ "typescript": hints, "javascript": hints }),
                ..Server::default()
            },
        ),
        (
            "tsc".to_string(),
            Server {
                // Or a project's `contentMappers` are left out.
                initialization_options: serde_json::json!({ "runExternalCode": true }),
                settings: serde_json::json!({ "js/ts": { "inlayHints": {
                    "variableTypes": { "enabled": true },
                    "functionLikeReturnTypes": { "enabled": true },
                } } }),
                ..Server::default()
            },
        ),
        (
            "vscode-html-language-server".to_string(),
            Server {
                initialization_options: formats,
                // It reads fields off this without looking whether it is there.
                settings: serde_json::json!({ "js/ts": { "implicitProjectConfig": {} } }),
                ..Server::default()
            },
        ),
    ])
}

impl Lsp {
    /// The defaults, then the user's file on top of them. A file that will not
    /// parse loses only itself.
    pub fn load(last: &Lsp) -> (Lsp, Vec<String>) {
        let (read, errors) = super::read_answers::<Lsp>(LSP, super::lsp_path(), last);
        (read.clamped(), errors)
    }


    /// Write it back. Called from a worker: this touches the filesystem, and
    /// the settings window has already applied what it says. Hands back what
    /// it wrote, so the notification it causes is recognised as ours (the
    /// sixth rule).
    pub fn save(&self) -> Result<String, String> {
        super::save_answers(LSP, super::lsp_path(), self, &Lsp::default(), DOCS, |text| {
            super::answers_in::<Lsp>(LSP, text, &Lsp::default()).0.clamped()
        })
    }

    pub fn clamped(mut self) -> Lsp {
        // Below a tenth of a second a hover fires while the pointer is still
        // travelling; past a few seconds nobody waits for it. `0` is a real
        // answer — "never" — so it is the one value the floor does not lift.
        if self.hover_delay_ms > 0 {
            self.hover_delay_ms = self.hover_delay_ms.clamp(100, 5_000);
        }
        // The same reasoning as the hover's, and the same `0`: below a tenth
        // of a second it fires while the caret is still travelling.
        if self.occurrence_delay_ms > 0 {
            self.occurrence_delay_ms = self.occurrence_delay_ms.clamp(100, 5_000);
        }
        // A list that opens on nothing typed at all is every name in the
        // project over the top of the file; past a handful the word is
        // finished before it appears.
        self.complete_after_chars = self.complete_after_chars.clamp(1, 8);
        // Narrower than this a formatter produces a column of fragments.
        self.popup_code_width = self.popup_code_width.clamp(20, 400);
        // A second is not enough for a server that is still indexing, and past
        // a few minutes nobody is still waiting for the answer. `0` is a real
        // answer — "wait for ever" — so the floor leaves it alone.
        if self.answer_timeout_ms > 0 {
            self.answer_timeout_ms = self.answer_timeout_ms.clamp(1_000, 300_000);
        }
        // Below a few hundred, prose written a paragraph to a line goes too.
        if self.generated_line_length > 0 {
            self.generated_line_length = self.generated_line_length.clamp(200, 100_000);
        }
        // Less than this and hardly a server gets as far as its first answer.
        if self.server_memory_percent > 0 {
            self.server_memory_percent = self.server_memory_percent.clamp(5, 100);
        }
        self
    }

    /// The servers somebody chose for a language. The names a config file would
    /// spell it by are good too.
    pub fn chosen_for(&self, language: crate::syntax::Language) -> Option<&Vec<String>> {
        let spelled = || self.chosen.iter().find(|(name, _)| crate::syntax::Language::called(name) == language).map(|(_, names)| names);
        self.chosen.get(language.lsp_id()).or_else(spelled)
    }

    /// Whether a file of this shape is one no server is to be told about.
    pub fn is_generated(&self, text: &ropey::Rope) -> bool {
        self.generated_line_length > 0
            && average_line(text) > self.generated_line_length
    }
}

/// The average line past which a file is taken for machine-written, unless
/// `generated_line_length` says another.
pub const GENERATED_LINE: usize = 1_000;

/// The bytes of an average line. The rope's two lengths, with nothing scanned.
pub fn average_line(text: &ropey::Rope) -> usize {
    text.len_bytes() / text.len_lines()
}

/// Every entry, in the order the file lists them, and the one line each gets
/// above it. Checked against the struct by a test, so a setting nobody
/// described does not get past `cargo test` — and read by the settings
/// window, which builds its rows out of this and nothing else.
pub const DOCS: &[(&str, &str)] = &[
    ("hover_delay_ms", "How long the pointer must rest on a word before its documentation opens, in milliseconds. 0 turns this off; the keyboard shortcut still works."),
    ("occurrence_delay_ms", "How long the caret must rest on a name before its other uses in the file are underlined, in milliseconds. 0 turns this off."),
    ("complete_while_typing", "Open the completion list as you type. Off, it opens only when asked for."),
    ("complete_after_chars", "How many characters to type before the list opens. A server's trigger characters, such as a dot, open it at once."),
    ("complete_selector", "Where typing opens the list, as a scope selector: \"source - comment - string\". Empty is everywhere. A server's trigger characters work regardless."),
    ("complete_triggers", "More characters that open the list at once, each where its scope selector matches: [{\"selector\": \"text.html\", \"characters\": \"<\"}]. For what a language wants that its server does not ask for."),
    ("complete_on_characters", "Accept the selected completion when you type a character the server says ends it, such as . or (, once some of the name is typed. The character is typed after it."),
    ("complete_documentation", "Show the documentation of the selected completion beside the list."),
    ("popup_code_width", "Column at which code in a popup is broken into several lines. Prose wraps at the popup's width instead."),
    ("answer_timeout_ms", "How long to wait for an answer from a server, in milliseconds. After three unanswered in a row it is restarted. 0 waits forever."),
    ("signature_while_typing", "Show a function's parameters as you type a call. Off, they are shown only when asked for."),
    ("generated_line_length", "Average line length, in bytes, above which a file is treated as generated and not sent to language servers, which can use gigabytes of memory on one. 0 sends every file."),
    ("use", "The language servers of a language, by the language's name, or that of any syntax: {\"python\": [\"basedpyright-langserver\", \"ruff\"], \"lua\": []}. All of those named are used, and no other, and [] is none. \"...\" among them is what Murci chooses by itself beside those: the linters the project has a configuration for and, where the list names no other, the best server installed. What only one can answer, the first that can does. A language left out has the best one installed, of those Murci knows, or the one its project brings, and beside it the linters the project has a configuration for. A server Murci does not know is named here and said where to find in `servers`."),
    ("server_memory_percent", "Most memory a language server and its children may use, as a percentage of the machine's. A server that goes over is restarted, and stopped if it keeps happening. 0 is no limit. Changing it restarts the servers. Only on Linux with systemd, and on a Mac."),
    ("servers", "What to say to each language server, by its name. `command` is the program to run, where that is not the name: {\"my-server\": {\"command\": \"/opt/my-server\", \"args\": [\"--stdio\"]}}. `args` replaces the arguments the editor would use, `env` is added to its environment, `initialization_options` is what it is told at startup, where {typescript} is the folder of the project's TypeScript, and `settings` is what it is configured with while it runs — each in whatever shape that server's own documentation describes, since none of it is the editor's vocabulary. A server left out here, and either of those two, keeps the editor's own; {} is nothing at all. A server nobody writes a line about is started exactly as before."),
];

/// Where the settings window puts a heading in this file: the entry a section
/// starts at, and what that section is called. In the order the entries are
/// in, because a heading is a place in the file rather than a grouping of its
/// own.
pub const SECTIONS: &[(&str, &str)] = &[
    ("hover_delay_ms", "Hover and Occurrences"),
    ("complete_while_typing", "Completion"),
    ("popup_code_width", "Popups"),
    ("answer_timeout_ms", "Timeouts"),
    ("signature_while_typing", "Signature Help"),
    ("generated_line_length", "Generated Files"),
    ("use", "Servers"),
];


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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_selector_is_asked_of_the_stack() {
        let stack = vec!["source.rust".to_string(), "comment.line.double-slash.rust".to_string()];
        assert!(scope_matches("", &stack));
        assert!(scope_matches("source", &stack));
        assert!(!scope_matches("source - comment", &stack));
        assert!(!scope_matches("text.html", &stack));
    }

    /// The shapes measured: a Vite bundle averages thousands of bytes a line,
    /// notes written a paragraph to a line a few hundred, code under a hundred.
    #[test]
    fn a_file_is_generated_by_its_average_line() {
        let config = Lsp::default();
        let lines = |n: usize, len: usize| ropey::Rope::from_str(&format!("{}\n", "x".repeat(len)).repeat(n));
        assert!(config.is_generated(&lines(4, 9_000)));
        assert!(!config.is_generated(&lines(40, 405)));
        assert!(!config.is_generated(&lines(300, 45)));
        assert!(!config.is_generated(&ropey::Rope::new()));
        // One huge line among many ordinary ones is a hand-written file still.
        let mut code = "y".repeat(50_000);
        code.push('\n');
        code.push_str(&format!("{}\n", "x".repeat(45)).repeat(2_000));
        assert!(!config.is_generated(&ropey::Rope::from_str(&code)));
        let off = Lsp { generated_line_length: 0, ..Lsp::default() };
        assert!(!off.is_generated(&lines(4, 9_000)));
    }

    #[test]
    fn every_heading_names_an_entry() {
        super::super::assert_sections(DOCS, SECTIONS);
    }

    #[test]
    fn every_setting_is_documented() {
        super::super::assert_documented(&Lsp::default(), DOCS);
    }

    /// The template *is* the defaults, written by the same function that would
    /// write the user's file.
    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/settings/lsp.json",
            DEFAULT_LSP,
            &crate::user::documented(&Lsp::default(), DOCS).unwrap(),
        );
    }

    /// What a server asking for a section of its settings is given, which is
    /// the one piece of this file the editor interprets rather than passes on.
    #[test]
    fn a_section_is_the_dotted_path_with_the_name_optional() {
        let settings = serde_json::json!({ "cargo": { "features": "all" } });
        let named = serde_json::json!({ "rust-analyzer": { "cargo": { "features": "all" } } });
        let wanted = serde_json::json!({ "features": "all" });
        // Written under the server's name, and written without it: a server
        // asking for `rust-analyzer.cargo` gets the same answer either way.
        assert_eq!(section_of(&named, "rust-analyzer.cargo"), wanted);
        assert_eq!(section_of(&settings, "rust-analyzer.cargo"), wanted);
        // And nothing there is nothing said, never a guess.
        assert_eq!(
            section_of(&settings, "gopls.buildFlags"),
            serde_json::Value::Null
        );
    }

    /// A line about one server says nothing of the others.
    #[test]
    fn a_server_left_out_keeps_its_answers() {
        let said: Lsp = crate::user::jsonc::from_str(r#"{ "servers": {
            "gopls": { "settings": { "gofumpt": true } },
            "taplo": { "args": ["lsp"], "settings": {} },
            "vscode-html-language-server": { "env": { "A": "b" } },
        } }"#).expect("reads");
        let defaults = default_servers();
        assert_eq!(said.servers["typescript-language-server"], defaults["typescript-language-server"]);
        assert_eq!(said.servers["gopls"].settings["gofumpt"], true);
        assert_eq!(said.servers["taplo"].settings, serde_json::json!({}));
        let html = &said.servers["vscode-html-language-server"];
        assert_eq!((html.env.len(), &html.settings), (1, &defaults["vscode-html-language-server"].settings));
    }

    #[test]
    fn nonsense_values_are_clamped_not_obeyed() {
        let config: Lsp =
            serde_json::from_str(r#"{ "hover_delay_ms": 9, "popup_code_width": 4 }"#).unwrap();
        let config = config.clamped();
        assert_eq!(config.hover_delay_ms, 100);
        assert_eq!(config.popup_code_width, 20);
        // Off is off, not "as fast as allowed".
        let off: Lsp = serde_json::from_str(r#"{ "hover_delay_ms": 0 }"#).unwrap();
        assert_eq!(off.clamped().hover_delay_ms, 0);
    }
}
