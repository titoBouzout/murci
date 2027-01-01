//! The languages that are known by name: what each is called, what its files
//! are, and what a language server calls it.
//!
//! One row each in the table below, and nothing about a language is said
//! anywhere else but what only it does. A syntax without a row is a language
//! too ([`Language::of_syntax`]), and can have a server once one is named for it.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

/// What is known of a language.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Facts {
    pub name: &'static str,
    /// LSP `languageId`, and its name in a config file.
    pub id: &'static str,
    /// The definition that colours it, where that goes by another name.
    syntax: Option<&'static str>,
    /// See [`Language::line_comment`].
    comment: Option<&'static str>,
    /// What its files end in, after a dot and in lower case. The first is what
    /// a new one is given.
    extensions: &'static [&'static str],
    /// The files that are it by their whole name.
    files: &'static [&'static str],
    /// What else a person calls it, in lower case.
    aliases: &'static [&'static str],
}

const PLAIN: Facts = Facts { name: "", id: "", syntax: None, comment: None, extensions: &[], files: &[], aliases: &[] };
const SLASHES: Facts = Facts { comment: Some("//"), ..PLAIN };
const HASH: Facts = Facts { comment: Some("#"), ..PLAIN };
const DASHES: Facts = Facts { comment: Some("--"), ..PLAIN };

macro_rules! languages {
    ($($language:ident: $facts:expr,)*) => {
        #[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
        pub enum Language {
            #[default]
            $($language,)*
            /// A syntax without a row.
            Other(&'static Facts),
        }

        impl Language {
            /// Those with a row.
            pub const ALL: &'static [Language] = &[$(Language::$language),*];

            fn facts(self) -> &'static Facts {
                match self {
                    $(Language::$language => const { &$facts },)*
                    Language::Other(facts) => facts,
                }
            }
        }
    };
}

languages! {
    PlainText: Facts { name: "Plain Text", id: "plaintext", extensions: &["txt"], aliases: &["text"], ..PLAIN },
    Rust: Facts { name: "Rust", id: "rust", extensions: &["rs"], ..SLASHES },
    Json: Facts {
        name: "JSON",
        id: "json",
        extensions: &["json", "jsonc", "webmanifest", "geojson", "jsonld", "code-workspace", "code-snippets", "avsc", "gltf"],
        files: &[".babelrc", ".swcrc", ".jshintrc", ".jscsrc", "bun.lock", "Pipfile.lock", "composer.lock", "flake.lock"],
        ..PLAIN
    },
    JavaScript: Facts { name: "JavaScript", id: "javascript", extensions: &["js", "jsx", "mjs", "cjs"], aliases: &["node", "javascriptreact"], ..SLASHES },
    TypeScript: Facts { name: "TypeScript", id: "typescript", extensions: &["ts", "mts", "cts"], ..SLASHES },
    // `bat` curates one called `TypeScriptReact` for the same scope, which is
    // dropped on the way in because Sublime answers for `source.tsx`.
    Tsx: Facts { name: "TSX", id: "typescriptreact", extensions: &["tsx"], ..SLASHES },
    Python: Facts { name: "Python", id: "python", extensions: &["py", "pyi"], aliases: &["python3"], ..HASH },
    Toml: Facts { name: "TOML", id: "toml", extensions: &["toml"], files: &["Cargo.lock"], ..HASH },
    Html: Facts { name: "HTML", id: "html", extensions: &["html", "htm"], ..PLAIN },
    Css: Facts { name: "CSS", id: "css", extensions: &["css", "scss"], ..PLAIN },
    Markdown: Facts { name: "Markdown", id: "markdown", extensions: &["md", "markdown"], ..PLAIN },
    C: Facts { name: "C", id: "c", extensions: &["c", "h"], ..SLASHES },
    Cpp: Facts { name: "C++", id: "cpp", extensions: &["cpp", "cc", "cxx", "hpp", "hh", "hxx"], ..SLASHES },
    Go: Facts { name: "Go", id: "go", extensions: &["go"], ..SLASHES },
    Java: Facts { name: "Java", id: "java", extensions: &["java"], ..SLASHES },
    CSharp: Facts { name: "C#", id: "csharp", extensions: &["cs"], ..SLASHES },
    Ruby: Facts { name: "Ruby", id: "ruby", extensions: &["rb", "rake", "gemspec"], files: &["Gemfile", "Rakefile"], ..HASH },
    Php: Facts { name: "PHP", id: "php", extensions: &["php"], ..SLASHES },
    Lua: Facts { name: "Lua", id: "lua", extensions: &["lua"], ..DASHES },
    Bash: Facts {
        name: "Shell",
        id: "shellscript",
        syntax: Some("Bash"),
        extensions: &["sh", "bash", "zsh"],
        files: &[".bashrc", ".bash_profile", ".zshrc", ".profile"],
        aliases: &["console"],
        ..HASH
    },
    Yaml: Facts { name: "YAML", id: "yaml", extensions: &["yaml", "yml"], ..HASH },
}

impl Language {
    pub fn from_path(path: &Path) -> Language {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let lower = name.to_ascii_lowercase();
        let of = |is: &dyn Fn(&Facts) -> bool| Language::ALL.iter().copied().find(|language| is(language.facts()));
        // What follows each dot, from the first: `a.html.erb` is not HTML.
        let after_dots = lower.match_indices('.').map(|(at, _)| &lower[at + 1..]);
        let by_extension = || after_dots.clone().find_map(|after| of(&|facts| facts.extensions.contains(&after)));
        // Sublime's own files are JSON with comments, but for these.
        let is_sublimes = |after: &str| after.starts_with("sublime-") && !matches!(after, "sublime-syntax" | "sublime-snippet" | "sublime-package");
        of(&|facts| facts.files.contains(&name))
            .or_else(by_extension)
            .or_else(|| after_dots.clone().next_back().is_some_and(is_sublimes).then_some(Language::Json))
            .unwrap_or_default()
    }

    /// What a file of it is called, after the dot: read back by `from_path`.
    pub fn extension(self) -> &'static str {
        self.facts().extensions.first().copied().unwrap_or("txt")
    }

    pub fn name(self) -> &'static str {
        self.facts().name
    }

    /// JavaScript, or TypeScript in either of its spellings.
    pub fn is_script(self) -> bool {
        matches!(self, Language::JavaScript | Language::TypeScript | Language::Tsx)
    }

    /// LSP `languageId`.
    pub fn lsp_id(self) -> &'static str {
        self.facts().id
    }

    /// Inverse of [`Language::lsp_id`]: what a config file — or a markdown code
    /// fence — spells a language. Its other names matter because a hover reply
    /// labels its code block the way a human would (` ```ts `, ` ```sh `), and
    /// a block we cannot name is a block we cannot colour.
    pub fn from_id(id: &str) -> Option<Language> {
        let id = id.trim().to_ascii_lowercase();
        let of = |is: &dyn Fn(&Facts) -> bool| Language::ALL.iter().copied().find(|language| is(language.facts()));
        of(&|facts| facts.id == id)
            .or_else(|| of(&|facts| facts.name.eq_ignore_ascii_case(&id) || facts.syntax.is_some_and(|name| name.eq_ignore_ascii_case(&id))))
            .or_else(|| of(&|facts| facts.extensions.contains(&&*id) || facts.aliases.contains(&&*id)))
    }

    /// The language a syntax colours, by the name the definition gives itself.
    pub fn of_syntax(name: &str) -> Language {
        let known = Language::ALL.iter().copied().find(|language| language.facts().syntax.unwrap_or(language.name()) == name);
        known.unwrap_or_else(|| Language::Other(unlisted(name)))
    }

    /// The same by any of the names a person calls one.
    pub fn called(name: &str) -> Language {
        Language::from_id(name).unwrap_or_else(|| Language::of_syntax(name.trim()))
    }

    /// What a line comment starts with — **only** as the fallback for a document
    /// the colourer has not answered about yet. The language's own
    /// `.tmPreferences` are the answer, through [`super::SyntaxRules`].
    ///
    /// A language whose comment does not fit "a token at the front of the line",
    /// as CSS's does not, has no answer here at all: that is
    /// `SyntaxRules::block_comment`.
    pub fn line_comment(self) -> Option<&'static str> {
        self.facts().comment
    }

    /// The Sublime syntax that colours this language, by the name the
    /// definition gives itself.
    ///
    /// `None` means "let the file name decide" — plain text has no syntax of
    /// its own to insist on, and insisting would stop an unknown extension
    /// from finding the definition that does know it.
    ///
    /// Guarded by a test: a name that no longer exists in the set is a
    /// language that silently stopped being coloured.
    pub fn syntax_name(self) -> Option<&'static str> {
        (self != Language::PlainText).then(|| self.facts().syntax.unwrap_or(self.name()))
    }
}

/// The facts of a syntax without a row, made once for each there is and kept
/// for as long as Murci runs, so that a language is as cheap to pass as ever.
fn unlisted(name: &str) -> &'static Facts {
    static MADE: Mutex<Vec<&'static Facts>> = Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(facts) = made.iter().find(|facts| facts.name.eq_ignore_ascii_case(name)) {
        return facts;
    }
    let id = name.to_lowercase().replace(' ', "-");
    let facts: &'static Facts = Box::leak(Box::new(Facts { name: Box::leak(name.into()), id: Box::leak(id.into()), ..PLAIN }));
    made.push(facts);
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two rows that claim the same would leave one of them unreachable.
    #[test]
    fn nothing_is_claimed_by_two_languages() {
        let mut seen = std::collections::HashMap::new();
        for language in Language::ALL {
            let facts = language.facts();
            let named = [facts.id].into_iter().chain(facts.files.iter().copied()).map(|name| ("name", name));
            for claim in named.chain(facts.extensions.iter().map(|ending| ("extension", *ending))) {
                assert_eq!(seen.insert(claim, language), None, "{claim:?}");
            }
            assert_eq!(facts.extensions.iter().find(|ending| ending.chars().any(|c| c.is_ascii_uppercase())), None);
        }
    }

    /// A syntax without a row is one language however often it is asked for.
    #[test]
    fn a_syntax_without_a_row_is_a_language() {
        let made = Language::of_syntax("Some Thing");
        assert_eq!((made, made.name(), made.lsp_id()), (Language::called("some thing"), "Some Thing", "some-thing"));
        assert_eq!(made.syntax_name(), Some("Some Thing"));
        assert_eq!(Language::of_syntax("Bash"), Language::Bash);
        assert_eq!(Language::called("yml"), Language::Yaml);
    }
}
