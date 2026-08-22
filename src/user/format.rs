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
    /// Lay a file out on the way to disk. Off by default, for the reason the
    /// language server's own version of this was off by default: a formatter
    /// that disagrees with how a project is kept rewrites the file under
    /// somebody who asked for a save and nothing else.
    pub on_save: bool,
    /// Whether the language server may lay a file out when no entry below
    /// matches it.
    pub language_server: bool,
    /// How long a formatter may take before it is killed.
    pub timeout_ms: u64,
    /// Names never laid out, whatever would match them. Matched against the
    /// file's *name*, with `*` for any run of characters — the same glob
    /// `find.json` uses, because it is the same kind of answer.
    pub ignore: Vec<String>,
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
            on_save: false,
            language_server: true,
            timeout_ms: 5_000,
            ignore: vec!["*.min.js".into(), "*.min.css".into()],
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
            command: words(&["biome", "format", "--stdin-file-path", "{file}"]),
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
            command: words(&["prettier", "--stdin-filepath", "{file}"]),
        },
        Formatter {
            name: "rustfmt".into(),
            extensions: words(&["rs"]),
            syntax: Vec::new(),
            when: Vec::new(),
            command: words(&["rustfmt", "--emit", "stdout", "--quiet"]),
        },
        Formatter {
            name: "ruff".into(),
            extensions: words(&["py", "pyi"]),
            syntax: Vec::new(),
            when: words(&["ruff.toml", ".ruff.toml"]),
            command: words(&["ruff", "format", "--stdin-filename", "{file}", "-"]),
        },
        Formatter {
            name: "black".into(),
            extensions: words(&["py", "pyi"]),
            syntax: Vec::new(),
            // Whatever ruff did not claim.
            when: Vec::new(),
            command: words(&["black", "-q", "--stdin-filename", "{file}", "-"]),
        },
        Formatter {
            name: "gofmt".into(),
            extensions: words(&["go"]),
            syntax: Vec::new(),
            when: Vec::new(),
            command: words(&["gofmt"]),
        },
        Formatter {
            name: "taplo".into(),
            extensions: words(&["toml"]),
            syntax: Vec::new(),
            when: Vec::new(),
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
            command: words(&["clang-format", "--assume-filename={file}"]),
        },
        Formatter {
            name: "shfmt".into(),
            extensions: words(&["sh", "bash", "zsh", "ksh"]),
            syntax: Vec::new(),
            // shfmt reads `.editorconfig` where there is one.
            when: Vec::new(),
            command: words(&["shfmt", "--filename", "{file}"]),
        },
    ]
}

impl Format {
    /// The template, then the user's file on top of it. A file that will not
    /// parse loses only itself.
    pub fn load() -> Format {
        let mut config: Format = super::jsonc::from_str(DEFAULT_FORMAT).unwrap_or_default();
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

    /// The file as the user reads it — the same text the template ships.
    pub fn to_jsonc(&self) -> Result<String, String> {
        super::documented(self, DOCS)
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
    ("on_save", "Lay a file out every time it is saved — with the formatter the project uses if one below matches it, otherwise with the language server. Off by default: a formatter that disagrees with how a project is kept would rewrite the file on a save asked for something else. With it on, the one file it would be wrong for is saved with `save_without_formatting`, which is the same chord with Shift on it."),
    ("language_server", "Let the language server lay a file out when no formatter below matches it. The formatters win where they match, because they are what the project's own build runs."),
    ("timeout_ms", "How long a formatter may take before it is killed. Past it the file is written exactly as it is on the screen — a save is never lost to a formatter that will not finish."),
    ("ignore", "Names never laid out, whatever would otherwise match them. `*` stands for any run of characters, and it is matched against the file's name rather than its path."),
    ("formatters", "The formatters, best first. The program is looked for in the project's own node_modules/.bin first, walking up from the file, and then on PATH. `extensions` and `syntax` say what an entry answers for — extensions are tried first, and `syntax` is matched inside the name of the definition the file is coloured with, which is how a file with no extension finds one. `when` is the names of the files that have to exist in the folder or above it, and is usually empty: it is there to make one entry yield to another (biome only where there is a biome.json, so prettier gets the rest) and to hold back a tool whose defaults are a style of their own (clang-format with no .clang-format is LLVM's house style). `command` is spawned directly, never through a shell: the text goes in on stdin and comes back on stdout, and `{file}`, `{dir}`, `{tabs}` and `{tab_width}` are substituted into it. Nothing here says how to lay code out — that is the project's own config file's to say."),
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
            &Format::default().to_jsonc().unwrap(),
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
