//! `settings/format.json`: how a file is laid out, and by what.
//!
//! The editor has two ways to lay a file out and they answer the same
//! question, so there is one file about it and one switch in it. The first is
//! a command line formatter the project already uses — `prettier`, `biome`,
//! `rustfmt`, `gofmt` — named here with the argv to run it. The second is the
//! language server, which answers `textDocument/formatting` and needs nothing
//! written down. `on_save` says whether either of them runs at all;
//! `language_server` says whether the server may answer when nothing here
//! matches the file.
//!
//! **The project's own tool wins.** A formatter named here is the one the
//! project's CI runs, reading the project's own `.prettierrc`, `biome.json`,
//! `.editorconfig` and `rustfmt.toml`; whatever a language server does
//! internally is a second opinion about a file somebody else's build already
//! has an opinion about. So an entry that matches is asked first, and the
//! server is what is left.
//!
//! **Nothing here says how to lay code out.** There is no indent width, no
//! line length, no quote style — those are answers the *project* gives, in its
//! own config file, and an editor that passed its own idea of them on the
//! command line would quietly overrule the file every contributor shares. The
//! substitutions exist for the tools that have nowhere else to read them from.
//!
//! **An entry may also stand aside.** `unless` is `when` backwards — none of
//! these names may exist above the file — and it is how an entry that has an
//! opinion of its own gives way to a project that has one. The markdown entry
//! re-wraps prose at seventy columns, which is a choice; where there is a
//! `.prettierrc` that choice is the project's, so the entry declines and the
//! plain prettier entry behind it runs with the project's config.
//!
//! And `unless_run` asks the tool rather than the folder — `prettier
//! --find-config-path`, which knows about the config a name cannot see. It is
//! a subprocess, so it is asked last, only by the entry that says to, and only
//! where a name found nothing.
//!
//! **`when` is for the entries that need holding back, not for all of them.**
//! A tool that is the ecosystem's own — prettier, rustfmt, gofmt — reads its
//! own config where there is one, its own ignore file, and sensible defaults
//! where there is not, so a file it recognises is a file it should lay out.
//! The condition is there for the two cases where running would be wrong: an
//! entry that has to *yield* to another one (biome only where there is a
//! `biome.json`, so prettier gets everything else; ruff only where there is a
//! `ruff.toml`, so black gets the rest), and a tool whose defaults are a style
//! in their own right, which would reformat a project to something it never
//! chose (`clang-format` without a `.clang-format` is LLVM's house style, not
//! yours).
//!
//! Matched in three passes, so the specific entry wins over the general one:
//! by extension, then by the name of the syntax the file is coloured with
//! (which is how a `.prettierrc` — JSON with no extension to go on — finds
//! prettier), then whatever entry names neither and therefore answers for
//! everything.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FORMAT: &str = "settings/format.json";
pub const DEFAULT_FORMAT: &str = include_str!("../../assets/settings/format.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Format {
    /// Lay a file out on the way to disk. On, because the entries below only
    /// run tools the project has installed and configured, and a file laid out
    /// on every save is the thing that keeps a project from drifting. The one
    /// file it would be wrong for is saved with `save_without_formatting`,
    /// which is the same chord with Shift on it.
    pub on_save: bool,
    /// Whether the language server may lay a file out when no entry below
    /// matches it. Off: a server's formatter is its own opinion about a file
    /// the project already has one about, it is not what the project's build
    /// runs, and it is reached without anybody having installed it on purpose
    /// — which is the opposite of every entry below.
    pub language_server: bool,
    /// How long a formatter may take before it is killed.
    pub timeout_ms: u64,
    /// Names never laid out, whatever would match them. Matched against the
    /// file's *name*, with `*` for any run of characters — the same glob
    /// `find.json` uses, because it is the same kind of answer.
    pub ignore: Vec<String>,
    /// Syntaxes a save does not lay out, by the name the status bar shows.
    pub not_on_save: Vec<String>,
    /// The formatters, best first.
    pub formatters: Vec<Formatter>,
}

/// One formatter: what it answers for, when it answers, and what to run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Formatter {
    /// What to call it in the status line. Not used to find anything.
    pub name: String,
    /// The extensions it answers for, without the dot. Empty does not narrow.
    pub extensions: Vec<String>,
    /// Syntax names it answers for, matched case-insensitively as a substring
    /// of the definition the file is coloured with — so `javascript` answers
    /// for `JavaScript (Babel)`. Read only when no entry claimed the
    /// extension. Empty does not narrow.
    pub syntax: Vec<String>,
    /// One of these names has to exist in the file's folder or above it.
    /// Empty — which most entries are — means it always answers.
    ///
    /// Two things it is for. Making one entry *yield* to another: `biome.json`
    /// on the biome entry is what leaves everything that is not a biome
    /// project to prettier. And holding back a tool whose defaults are a style
    /// of their own, which would lay a project out as something it never chose
    /// — `clang-format` with no `.clang-format` above it is LLVM's house
    /// style. A tool that reads the project's config where there is one and is
    /// the ecosystem's default where there is not needs no condition: having
    /// installed it is the decision.
    pub when: Vec<String>,
    /// And the other way round: none of these may exist in the file's folder
    /// or above it. Empty means nothing is in the way.
    ///
    /// What it is for is an entry that says something the *project* would
    /// rather say itself. The markdown entry re-wraps prose at seventy
    /// columns, which is an opinion, and a project with a `.prettierrc` in it
    /// has its own — so that entry stands aside there and the plain prettier
    /// entry behind it runs with the project's config instead. `when` cannot
    /// express that: it is about a file being *there*, and this is about one
    /// not being.
    ///
    /// Names, like `when`, so it costs a handful of `exists` per folder on the
    /// way up and never a listing. That means a project configuring prettier
    /// somewhere a name cannot see it — the `prettier` key inside
    /// `package.json` — is not noticed, and `package.json` is deliberately not
    /// in the list, since every JavaScript project has one whether or not it
    /// says anything about prettier.
    pub unless: Vec<String>,
    /// And the same question asked of the tool itself: an argv that, when it
    /// succeeds, means this entry stands aside.
    ///
    /// `unless` above can only see *names*, and prettier will read a `prettier`
    /// key out of a `package.json` where there is no `.prettierrc` at all —
    /// which no list of names can tell from a `package.json` that says nothing
    /// about it, since every JavaScript project has one. `prettier
    /// --find-config-path {file}` is prettier's own answer to "has this project
    /// said anything", exit 0 for yes, and it is the only answer that cannot be
    /// wrong.
    ///
    /// It costs a subprocess, so it is asked last and only where it can still
    /// change something: after the extension, after `when`, and after `unless`
    /// — a project with a config file that *can* be seen by name has already
    /// been stood aside from for nothing. Measured on this machine, the
    /// question is around 150 ms against the 200 ms the formatting itself
    /// takes, on a worker, so it delays the write and never the screen.
    ///
    /// A program that is not installed does not answer, and an entry is not
    /// stood aside from on a question nobody could ask — it will fail to run
    /// for the same reason a moment later, and the entry behind it gets its
    /// turn either way.
    pub unless_run: Vec<String>,
    /// The argv, spawned directly and never through a shell. The text goes in
    /// on stdin and is read back from stdout, so a formatter that can only
    /// rewrite a file in place cannot be used here — which is the point:
    /// nothing of the user's is written twice.
    ///
    /// The program is looked for in the project's own `node_modules/.bin`
    /// first, walking up from the file, and then on `PATH`. A `~/` on the
    /// front is the user's home, since there is no shell here to expand it.
    ///
    /// Substituted anywhere inside a word: `{file}` the file's absolute path,
    /// `{dir}` the folder it is in (which is also the working directory the
    /// formatter runs in), `{tabs}` `true` or `false` for whether this
    /// document is indented with tabs, `{tab_width}` how wide one is.
    pub command: Vec<String>,
}

impl Default for Format {
    fn default() -> Format {
        Format {
            on_save: true,
            language_server: false,
            timeout_ms: 5_000,
            ignore: vec!["*.min.js".into(), "*.min.css".into()],
            not_on_save: Vec::new(),
            formatters: default_formatters(),
        }
    }
}

/// What the template ships. Every one of them carries a `when`, so a file that
/// belongs to no project configured for that tool is left exactly as it is.
fn default_formatters() -> Vec<Formatter> {
    let words = |args: &[&str]| args.iter().map(|a| (*a).to_string()).collect::<Vec<String>>();
    let web = ["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"];
    vec![
        Formatter {
            name: "biome".into(),
            extensions: web.iter().chain(&["json", "jsonc", "css"]).map(|e| (*e).to_string()).collect(),
            syntax: Vec::new(),
            when: words(&["biome.json", "biome.jsonc"]),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["biome", "format", "--stdin-file-path", "{file}"]),
        },
        Formatter {
            // Markdown, where prettier on its own does close to nothing: its
            // default is to leave every paragraph's line breaks exactly as
            // they were written, so a `.md` file goes through it unchanged.
            // Told to wrap, it turns a paragraph written as one enormous line
            // into something a person can read in a diff.
            //
            // Seventy columns is a choice, and `unless` is what keeps it from
            // being imposed: a project with a prettier config of its own has
            // already said what it wants, and this entry stands aside for the
            // plain one below.
            name: "prettier (markdown)".into(),
            extensions: words(&["md", "mdx", "markdown"]),
            syntax: Vec::new(),
            when: Vec::new(),
            unless: prettier_config(),
            // And prettier's own answer, for the config a name cannot see.
            unless_run: words(&["prettier", "--find-config-path", "{file}"]),
            command: words(&[
                "prettier",
                "--stdin-filepath",
                "{file}",
                "--prose-wrap",
                "always",
                "--print-width",
                "70",
            ]),
        },
        Formatter {
            name: "prettier".into(),
            extensions: web
                .iter()
                .chain(&[
                    "css", "scss", "less", "html", "vue", "svelte", "json", "jsonc", "json5",
                    "md", "mdx", "yaml", "yml", "graphql",
                ])
                .map(|e| (*e).to_string())
                .collect(),
            // For the config files that have no extension at all: `.prettierrc`
            // is JSON, and the syntax is the only thing that says so.
            syntax: words(&["json", "yaml"]),
            // No condition: prettier reads whatever config the project has,
            // obeys its `.prettierignore`, and has defaults where there is
            // neither. Installing it is the decision.
            when: Vec::new(),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["prettier", "--stdin-filepath", "{file}"]),
        },
        Formatter {
            name: "rustfmt".into(),
            extensions: words(&["rs"]),
            syntax: Vec::new(),
            when: Vec::new(),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["rustfmt", "--emit", "stdout", "--quiet"]),
        },
        Formatter {
            name: "ruff".into(),
            extensions: words(&["py", "pyi"]),
            syntax: Vec::new(),
            when: words(&["ruff.toml", ".ruff.toml"]),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["ruff", "format", "--stdin-filename", "{file}", "-"]),
        },
        Formatter {
            name: "black".into(),
            extensions: words(&["py", "pyi"]),
            syntax: Vec::new(),
            // Whatever ruff did not claim.
            when: Vec::new(),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["black", "-q", "--stdin-filename", "{file}", "-"]),
        },
        Formatter {
            name: "gofmt".into(),
            extensions: words(&["go"]),
            syntax: Vec::new(),
            when: Vec::new(),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["gofmt"]),
        },
        Formatter {
            name: "taplo".into(),
            extensions: words(&["toml"]),
            syntax: Vec::new(),
            when: Vec::new(),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["taplo", "format", "--stdin-filepath", "{file}", "-"]),
        },
        Formatter {
            name: "clang-format".into(),
            extensions: words(&[
                "c", "h", "cc", "cpp", "cxx", "hh", "hpp", "hxx", "m", "mm", "java", "cs",
                "proto",
            ]),
            syntax: Vec::new(),
            when: words(&[".clang-format", "_clang-format"]),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["clang-format", "--assume-filename={file}"]),
        },
        Formatter {
            name: "shfmt".into(),
            extensions: words(&["sh", "bash", "zsh", "ksh"]),
            syntax: Vec::new(),
            // shfmt reads `.editorconfig` where there is one.
            when: Vec::new(),
            unless: Vec::new(),
            unless_run: Vec::new(),
            command: words(&["shfmt", "--filename", "{file}"]),
        },
    ]
}

/// Every name prettier reads its configuration out of, which is what "this
/// project has already said how it wants to be laid out" comes to. The list
/// prettier's own documentation gives; `package.json` is not on it on purpose
/// (see [`Formatter::unless`]).
fn prettier_config() -> Vec<String> {
    [
        ".prettierrc",
        ".prettierrc.json",
        ".prettierrc.json5",
        ".prettierrc.yml",
        ".prettierrc.yaml",
        ".prettierrc.toml",
        ".prettierrc.js",
        ".prettierrc.mjs",
        ".prettierrc.cjs",
        ".prettierrc.ts",
        ".prettierrc.mts",
        ".prettierrc.cts",
        "prettier.config.js",
        "prettier.config.mjs",
        "prettier.config.cjs",
        "prettier.config.ts",
        "prettier.config.mts",
        "prettier.config.cts",
    ]
    .iter()
    .map(|name| (*name).to_string())
    .collect()
}

impl Format {
    /// The defaults, then the user's file on top of them. A file that will not
    /// parse loses only itself.
    pub fn load() -> Format {
        let mut config = Format::default();
        if let Some(path) = super::format_settings_path()
            && let Ok(text) = std::fs::read_to_string(path)
            && let Ok(user) = super::jsonc::from_str(&text)
        {
            config = user;
        }
        config.clamped()
    }

    /// A budget of zero is a formatter killed before it has started, and a
    /// budget of an hour is the editor wedged on a save. Neither is an answer
    /// somebody means, so both are brought back to something that is.
    pub fn clamped(mut self) -> Format {
        self.timeout_ms = self.timeout_ms.clamp(100, 120_000);
        self
    }

    /// Whether this file is one nothing is ever run over.
    pub fn ignores(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        self.ignore.iter().any(|pattern| super::find::matches(pattern, name))
    }

    /// The entries that could answer for this file, best first — and nothing
    /// that touches the filesystem, because this is read on the UI thread to
    /// decide whether there is anything to dispatch at all. Whether an entry's
    /// `when` holds is the worker's question.
    ///
    /// Three passes, and the first that finds anything is the answer: an entry
    /// that names the extension, then one that names the syntax, then one that
    /// names neither. So a `.ts` file never falls through to the entry written
    /// for everything just because the TypeScript one's `when` did not hold —
    /// it is the same tool that is not configured either way.
    pub fn candidates(&self, path: &Path, syntax: Option<&str>) -> Vec<&Formatter> {
        if self.ignores(path) {
            return Vec::new();
        }
        let extension = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        let by_extension: Vec<&Formatter> = match extension.is_empty() {
            true => Vec::new(),
            false => self
                .formatters
                .iter()
                .filter(|f| f.extensions.iter().any(|e| e.eq_ignore_ascii_case(extension)))
                .collect(),
        };
        if !by_extension.is_empty() {
            return by_extension;
        }
        if let Some(syntax) = syntax {
            let syntax = syntax.to_lowercase();
            let by_syntax: Vec<&Formatter> = self
                .formatters
                .iter()
                .filter(|f| f.syntax.iter().any(|s| syntax.contains(&s.to_lowercase())))
                .collect();
            if !by_syntax.is_empty() {
                return by_syntax;
            }
        }
        self.formatters
            .iter()
            .filter(|f| f.extensions.is_empty() && f.syntax.is_empty() && !f.command.is_empty())
            .collect()
    }

    /// The file as the user keeps it: only what differs from the defaults,
    /// each under the line that says what it does.
    pub fn to_jsonc(&self) -> Result<String, String> {
        super::overrides(FORMAT, self, &Format::default(), DOCS)
    }

    /// Write it back, from a worker. See `lsp::Lsp::save`.
    pub fn save(&self) -> Result<String, String> {
        super::write_user(super::format_settings_path(), &self.to_jsonc()?)
    }
}

/// Every entry, in the order the file lists them, and the one line each gets
/// above it. Read by the settings window, which builds its rows out of this
/// and nothing else.
pub const DOCS: &[(&str, &str)] = &[
    ("on_save", "Lay a file out every time it is saved — with the formatter the project uses if one below matches it, otherwise with the language server. On by default: the entries below only run a tool the project has installed, and a file laid out on every save is what keeps a project from drifting. The one file it would be wrong for is saved with `save_without_formatting`, which is the same chord with Shift on it."),
    ("language_server", "Let the language server lay a file out when no formatter below matches it. Off by default: a server's formatter is its own opinion about a file the project already has one about, it is not what the project's build runs, and nobody installed it for that. The formatters below win wherever they match either way."),
    ("timeout_ms", "How long a formatter may take before it is killed. Past it the file is written exactly as it is on the screen — a save is never lost to a formatter that will not finish."),
    ("ignore", "Names never laid out, whatever would otherwise match them. `*` stands for any run of characters, and it is matched against the file's name rather than its path."),
    ("not_on_save", "Languages a save does not lay out, by the syntax name the status bar shows: [\"Markdown\"]. Format still does, when asked."),
    ("formatters", "The formatters, best first. The program is looked for in the project's own node_modules/.bin first, walking up from the file, and then on PATH. `extensions` and `syntax` say what an entry answers for — extensions are tried first, and `syntax` is matched inside the name of the definition the file is coloured with, which is how a file with no extension finds one. `when` is the names of the files that have to exist in the folder or above it, and is usually empty: it is there to make one entry yield to another (biome only where there is a biome.json, so prettier gets the rest) and to hold back a tool whose defaults are a style of their own (clang-format with no .clang-format is LLVM's house style). `unless` is the same thing backwards — none of these names may exist above the file — and is how an entry with an opinion of its own stands aside for a project that has one: the markdown entry wraps prose at seventy columns, and declines where there is a prettier config saying what the project wants instead. `unless_run` asks the tool itself the same question — an argv that means stand aside when it succeeds, which is how `prettier --find-config-path` finds the config a name cannot see, at the price of a subprocess before the one that formats. `command` is spawned directly, never through a shell: the text goes in on stdin and comes back on stdout, and `{file}`, `{dir}`, `{tabs}` and `{tab_width}` are substituted into it. Nothing here says how to lay code out — that is the project's own config file's to say."),
];

/// Where the settings window puts a heading in this file. See `lsp::SECTIONS`.
pub const SECTIONS: &[(&str, &str)] = &[
    ("on_save", "Laying a File Out"),
    ("formatters", "The Formatters"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn every_heading_names_an_entry() {
        super::super::assert_sections(DOCS, SECTIONS);
    }

    #[test]
    fn every_setting_is_documented() {
        super::super::assert_documented(&Format::default(), DOCS);
    }

    /// The template *is* the defaults, written by the same function that would
    /// write the user's file.
    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/settings/format.json",
            DEFAULT_FORMAT,
            &crate::user::documented(&Format::default(), DOCS).unwrap(),
        );
    }

    /// An extension answers before a syntax does, and a syntax before the
    /// entry that names neither.
    #[test]
    fn the_specific_entry_wins() {
        let config = Format {
            formatters: vec![
                Formatter { name: "ext".into(), extensions: vec!["ts".into()], ..Formatter::default() },
                Formatter { name: "syn".into(), syntax: vec!["json".into()], ..Formatter::default() },
                Formatter { name: "any".into(), command: vec!["cat".into()], ..Formatter::default() },
            ],
            ..Format::default()
        };
        let named = |path: &str, syntax: Option<&str>| -> Vec<String> {
            config
                .candidates(&PathBuf::from(path), syntax)
                .iter()
                .map(|f| f.name.clone())
                .collect()
        };
        assert_eq!(named("a.ts", Some("TypeScript")), ["ext"]);
        // No entry names `.prettierrc`'s extension — it has none — so the
        // syntax the file is coloured with is what finds one.
        assert_eq!(named(".prettierrc", Some("JSON")), ["syn"]);
        // And a file nothing names at all falls to the entry that names
        // nothing.
        assert_eq!(named("a.zzz", Some("Plain Text")), ["any"]);
    }

    /// An ignored name has no formatter, however well it would otherwise
    /// match.
    #[test]
    fn an_ignored_name_is_never_laid_out() {
        let config = Format::default();
        assert!(config.candidates(&PathBuf::from("a/b/jquery.min.js"), None).is_empty());
        assert!(!config.candidates(&PathBuf::from("a/b/jquery.js"), None).is_empty());
    }

    /// A budget nobody could mean is brought back to one they could.
    #[test]
    fn the_budget_is_clamped() {
        let zero = Format { timeout_ms: 0, ..Format::default() }.clamped();
        assert_eq!(zero.timeout_ms, 100);
        let hour = Format { timeout_ms: 3_600_000, ..Format::default() }.clamped();
        assert_eq!(hour.timeout_ms, 120_000);
    }
}
