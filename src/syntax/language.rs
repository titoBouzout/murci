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
    syntax: Coloured,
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

/// The definition that colours a language.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Coloured {
    /// The one of its own name.
    Itself,
    By(&'static str),
    /// There is none for it.
    Not,
}

const PLAIN: Facts = Facts { name: "", id: "", syntax: Coloured::Itself, comment: None, extensions: &[], files: &[], aliases: &[] };
const SLASHES: Facts = Facts { comment: Some("//"), ..PLAIN };
const HASH: Facts = Facts { comment: Some("#"), ..PLAIN };
const DASHES: Facts = Facts { comment: Some("--"), ..PLAIN };
const PERCENT: Facts = Facts { comment: Some("%"), ..PLAIN };
const SEMICOLON: Facts = Facts { comment: Some(";"), ..PLAIN };

impl Facts {
    fn coloured(&self) -> Option<&'static str> {
        match self.syntax {
            Coloured::Itself => Some(self.name),
            Coloured::By(name) => Some(name),
            Coloured::Not => None,
        }
    }
}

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
    PlainText: Facts { name: "Plain Text", id: "plaintext", syntax: Coloured::Not, extensions: &["txt"], aliases: &["text"], ..PLAIN },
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
    Css: Facts { name: "CSS", id: "css", extensions: &["css"], ..PLAIN },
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
        syntax: Coloured::By("Bash"),
        extensions: &["sh", "bash", "zsh"],
        files: &[".bashrc", ".bash_profile", ".zshrc", ".profile"],
        aliases: &["console"],
        ..HASH
    },
    Yaml: Facts { name: "YAML", id: "yaml", extensions: &["yaml", "yml"], ..HASH },
    Scss: Facts { name: "SCSS", id: "scss", extensions: &["scss"], ..SLASHES },
    Less: Facts { name: "Less", id: "less", extensions: &["less"], ..SLASHES },
    Sass: Facts { name: "Sass", id: "sass", extensions: &["sass"], ..SLASHES },
    Vue: Facts { name: "Vue", id: "vue", syntax: Coloured::By("Vue Component"), extensions: &["vue"], ..PLAIN },
    Svelte: Facts { name: "Svelte", id: "svelte", extensions: &["svelte"], ..PLAIN },
    Astro: Facts { name: "Astro", id: "astro", syntax: Coloured::By("HTML (Astro)"), extensions: &["astro"], ..PLAIN },
    Mdx: Facts { name: "MDX", id: "mdx", extensions: &["mdx"], ..PLAIN },
    Handlebars: Facts { name: "Handlebars", id: "handlebars", extensions: &["hbs", "handlebars"], ..PLAIN },
    Liquid: Facts { name: "Liquid", id: "liquid", syntax: Coloured::By("HTML (Liquid)"), extensions: &["liquid"], ..PLAIN },
    Blade: Facts { name: "Blade", id: "blade", syntax: Coloured::By("HTML (Blade)"), extensions: &["blade.php"], ..PLAIN },
    Twig: Facts { name: "Twig", id: "twig", syntax: Coloured::By("HTML (Twig)"), extensions: &["twig"], ..PLAIN },
    Erb: Facts { name: "ERB", id: "erb", syntax: Coloured::By("HTML (Rails)"), extensions: &["erb", "rhtml"], ..PLAIN },
    Xml: Facts { name: "XML", id: "xml", extensions: &["xml", "xsd", "xsl", "svg"], ..PLAIN },
    Dtd: Facts { name: "DTD", id: "dtd", extensions: &["dtd"], ..PLAIN },
    ObjectiveC: Facts { name: "Objective-C", id: "objective-c", ..SLASHES },
    ObjectiveCpp: Facts { name: "Objective-C++", id: "objective-cpp", extensions: &["mm"], ..SLASHES },
    Cmake: Facts { name: "CMake", id: "cmake", extensions: &["cmake"], files: &["CMakeLists.txt"], ..HASH },
    Zig: Facts { name: "Zig", id: "zig", extensions: &["zig", "zon"], ..SLASHES },
    D: Facts { name: "D", id: "d", extensions: &["d", "di"], ..SLASHES },
    Odin: Facts { name: "Odin", id: "odin", extensions: &["odin"], ..SLASHES },
    Nim: Facts { name: "Nim", id: "nim", extensions: &["nim", "nims", "nimble"], ..HASH },
    Crystal: Facts { name: "Crystal", id: "crystal", extensions: &["cr"], ..HASH },
    Gleam: Facts { name: "Gleam", id: "gleam", extensions: &["gleam"], ..SLASHES },
    Vala: Facts { name: "Vala", id: "vala", extensions: &["vala", "vapi"], ..SLASHES },
    Roc: Facts { name: "Roc", id: "roc", extensions: &["roc"], ..HASH },
    Pony: Facts { name: "Pony", id: "pony", syntax: Coloured::Not, extensions: &["pony"], ..SLASHES },
    Haxe: Facts { name: "Haxe", id: "haxe", extensions: &["hx"], ..SLASHES },
    Kotlin: Facts { name: "Kotlin", id: "kotlin", extensions: &["kt", "kts"], ..SLASHES },
    Scala: Facts { name: "Scala", id: "scala", extensions: &["scala", "sbt", "sc"], ..SLASHES },
    Groovy: Facts { name: "Groovy", id: "groovy", extensions: &["groovy", "gradle"], ..SLASHES },
    Apex: Facts { name: "Apex", id: "apex", syntax: Coloured::By("Java (Apex)"), extensions: &["apex"], ..SLASHES },
    Clojure: Facts { name: "Clojure", id: "clojure", extensions: &["clj", "cljc", "edn"], ..SEMICOLON },
    ClojureScript: Facts { name: "ClojureScript", id: "clojurescript", extensions: &["cljs"], ..SEMICOLON },
    FSharp: Facts { name: "F#", id: "fsharp", extensions: &["fs", "fsi", "fsx"], ..SLASHES },
    Luau: Facts { name: "Luau", id: "luau", extensions: &["luau"], ..DASHES },
    Teal: Facts { name: "Teal", id: "teal", extensions: &["tl"], ..DASHES },
    Perl: Facts { name: "Perl", id: "perl", extensions: &["pl", "pm"], ..HASH },
    R: Facts { name: "R", id: "r", extensions: &["r"], ..HASH },
    Julia: Facts { name: "Julia", id: "julia", extensions: &["jl"], ..HASH },
    Matlab: Facts { name: "MATLAB", id: "matlab", extensions: &["matlab"], ..PERCENT },
    Swift: Facts { name: "Swift", id: "swift", extensions: &["swift"], ..SLASHES },
    Dart: Facts { name: "Dart", id: "dart", extensions: &["dart"], ..SLASHES },
    Elixir: Facts { name: "Elixir", id: "elixir", extensions: &["ex", "exs"], ..HASH },
    Eex: Facts { name: "EEx", id: "eelixir", syntax: Coloured::By("HTML (EEx)"), extensions: &["eex", "leex"], ..PLAIN },
    Erlang: Facts { name: "Erlang", id: "erlang", extensions: &["erl", "hrl"], ..PERCENT },
    Elm: Facts { name: "Elm", id: "elm", extensions: &["elm"], ..DASHES },
    Haskell: Facts { name: "Haskell", id: "haskell", extensions: &["hs"], ..DASHES },
    Cabal: Facts { name: "Cabal", id: "cabal", extensions: &["cabal"], ..DASHES },
    OCaml: Facts { name: "OCaml", id: "ocaml", extensions: &["ml", "mli"], ..PLAIN },
    PureScript: Facts { name: "PureScript", id: "purescript", extensions: &["purs"], ..DASHES },
    ReScript: Facts { name: "ReScript", id: "rescript", extensions: &["res", "resi"], ..SLASHES },
    Rocq: Facts { name: "Rocq", id: "coq", aliases: &["coq"], ..PLAIN },
    Dhall: Facts { name: "Dhall", id: "dhall", extensions: &["dhall"], ..DASHES },
    Sml: Facts { name: "SML", id: "sml", extensions: &["sml"], ..PLAIN },
    Lean: Facts { name: "Lean", id: "lean4", syntax: Coloured::By("Lean 4"), extensions: &["lean"], ..DASHES },
    Idris: Facts { name: "Idris", id: "idris2", extensions: &["idr"], ..DASHES },
    Racket: Facts { name: "Racket", id: "racket", extensions: &["rkt"], ..SEMICOLON },
    Lisp: Facts { name: "Lisp", id: "lisp", extensions: &["lisp"], ..SEMICOLON },
    Fish: Facts { name: "Fish", id: "fish", extensions: &["fish"], ..HASH },
    Nushell: Facts { name: "Nushell", id: "nushell", syntax: Coloured::By("nushell"), extensions: &["nu"], ..HASH },
    Just: Facts { name: "Just", id: "just", extensions: &["just"], files: &["justfile", "Justfile", ".justfile"], ..HASH },
    PowerShell: Facts { name: "PowerShell", id: "powershell", extensions: &["ps1", "psm1", "psd1"], ..HASH },
    VimL: Facts { name: "VimL", id: "vim", extensions: &["vim"], files: &[".vimrc", ".gvimrc"], ..PLAIN },
    Awk: Facts { name: "AWK", id: "awk", extensions: &["awk"], ..HASH },
    Helm: Facts { name: "Helm", id: "helm", ..PLAIN },
    Bicep: Facts { name: "Bicep", id: "bicep", extensions: &["bicep"], ..SLASHES },
    Bicepparam: Facts { name: "Bicep Parameters", id: "bicep-params", syntax: Coloured::By("Bicepparam"), extensions: &["bicepparam"], ..SLASHES },
    Pkl: Facts { name: "Pkl", id: "pkl", extensions: &["pkl"], ..SLASHES },
    Kdl: Facts { name: "KDL", id: "kdl", extensions: &["kdl"], ..SLASHES },
    BitBake: Facts { name: "BitBake", id: "bitbake", extensions: &["bb", "bbappend", "bbclass"], ..HASH },
    Devicetree: Facts { name: "Devicetree", id: "dts", extensions: &["dts", "dtsi"], ..SLASHES },
    Dockerfile: Facts { name: "Dockerfile", id: "dockerfile", extensions: &["dockerfile"], files: &["Dockerfile", "Containerfile"], ..HASH },
    Terraform: Facts { name: "Terraform", id: "terraform", extensions: &["tf"], ..HASH },
    Nix: Facts { name: "Nix", id: "nix", extensions: &["nix"], ..HASH },
    Puppet: Facts { name: "Puppet", id: "puppet", extensions: &["pp"], ..HASH },
    Nginx: Facts { name: "nginx", id: "nginx", files: &["nginx.conf"], ..HASH },
    Jsonnet: Facts { name: "Jsonnet", id: "jsonnet", syntax: Coloured::By("jsonnet"), extensions: &["jsonnet", "libsonnet"], ..SLASHES },
    Cue: Facts { name: "CUE", id: "cue", extensions: &["cue"], ..SLASHES },
    Rego: Facts { name: "Rego", id: "rego", extensions: &["rego"], ..HASH },
    Sql: Facts { name: "SQL", id: "sql", extensions: &["sql"], ..DASHES },
    PostgreSql: Facts { name: "PostgreSQL", id: "postgresql", extensions: &["pgsql"], ..DASHES },
    GraphQl: Facts { name: "GraphQL", id: "graphql", extensions: &["graphql", "graphqls", "gql"], ..HASH },
    Protobuf: Facts { name: "Protocol Buffer", id: "proto", extensions: &["proto"], aliases: &["protobuf"], ..SLASHES },
    Prisma: Facts { name: "Prisma", id: "prisma", extensions: &["prisma"], ..SLASHES },
    Smithy: Facts { name: "Smithy", id: "smithy", extensions: &["smithy"], ..SLASHES },
    Latex: Facts { name: "LaTeX", id: "latex", extensions: &["tex", "ltx"], ..PERCENT },
    Bibtex: Facts { name: "BibTeX", id: "bibtex", extensions: &["bib"], ..PLAIN },
    Typst: Facts { name: "Typst", id: "typst", extensions: &["typ"], ..SLASHES },
    Restructuredtext: Facts { name: "reStructuredText", id: "restructuredtext", extensions: &["rst"], aliases: &["rst"], ..PLAIN },
    Gherkin: Facts { name: "Gherkin", id: "cucumber", extensions: &["feature"], ..HASH },
    Glsl: Facts { name: "GLSL", id: "glsl", extensions: &["glsl", "vert", "frag", "comp", "geom", "tesc", "tese"], ..SLASHES },
    Hlsl: Facts { name: "HLSL", id: "hlsl", extensions: &["hlsl", "hlsli"], ..SLASHES },
    Slang: Facts { name: "Slang", id: "slang", extensions: &["slang"], ..SLASHES },
    Wgsl: Facts { name: "WGSL", id: "wgsl", extensions: &["wgsl"], ..SLASHES },
    Slint: Facts { name: "Slint", id: "slint", extensions: &["slint"], ..SLASHES },
    GdScript: Facts { name: "GDScript", id: "gdscript", syntax: Coloured::By("GDScript (Godot Engine)"), extensions: &["gd"], ..HASH },
    Qml: Facts { name: "QML", id: "qml", extensions: &["qml"], ..SLASHES },
    Verilog: Facts { name: "Verilog", id: "verilog", extensions: &["v"], ..SLASHES },
    SystemVerilog: Facts { name: "SystemVerilog", id: "systemverilog", extensions: &["sv", "svh", "vh"], ..SLASHES },
    Vhdl: Facts { name: "VHDL", id: "vhdl", extensions: &["vhd", "vhdl"], ..DASHES },
    Fortran: Facts { name: "Fortran", id: "fortran", syntax: Coloured::By("Fortran (Modern)"), extensions: &["f90", "f95", "f03", "f08"], ..PLAIN },
    FortranFixed: Facts { name: "Fortran (Fixed Form)", id: "FortranFixedForm", extensions: &["f", "f77", "for"], ..PLAIN },
    Ada: Facts { name: "Ada", id: "ada", extensions: &["adb", "ads"], ..DASHES },
    Assembly: Facts { name: "Assembly", id: "asm", syntax: Coloured::By("x86_64 Assembly"), extensions: &["asm", "nasm"], ..SEMICOLON },
    ArmAssembly: Facts { name: "ARM Assembly", id: "arm", extensions: &["s"], ..PLAIN },
    Solidity: Facts { name: "Solidity", id: "solidity", extensions: &["sol"], ..SLASHES },
    RobotFramework: Facts { name: "Robot Framework", id: "robotframework", extensions: &["robot"], ..HASH },
    Graphviz: Facts { name: "Graphviz", id: "dot", syntax: Coloured::By("Graphviz (DOT)"), extensions: &["dot", "gv"], ..SLASHES },
    Starlark: Facts { name: "Starlark", id: "starlark", extensions: &["bzl", "bazel", "star"], files: &["BUILD", "WORKSPACE"], ..HASH },
    GithubActions: Facts { name: "GitHub Actions", id: "github-actions-workflow", syntax: Coloured::By("Github Actions"), ..HASH },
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

    /// What is mostly read, not run.
    pub fn is_prose(self) -> bool {
        matches!(self, Language::PlainText | Language::Markdown | Language::Mdx | Language::Latex | Language::Typst | Language::Restructuredtext)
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
        let is_known = |facts: &Facts| facts.extensions.contains(&&*id) || facts.aliases.contains(&&*id);
        Language::named(&id).or_else(|| Language::ALL.iter().copied().find(|language| is_known(language.facts())))
    }

    /// The language a syntax colours, by the name the definition gives itself.
    pub fn of_syntax(name: &str) -> Language {
        // Plain text insists on no syntax, and is the one of its name all the same.
        let known = Language::ALL.iter().copied().find(|language| language.syntax_name() == Some(name) || *language == Language::PlainText && language.name() == name);
        known.unwrap_or_else(|| Language::Other(unlisted(name)))
    }

    /// The same by any of the names a person calls one.
    pub fn called(name: &str) -> Language {
        // With a capital it is a name and no ending or nickname: Zsh is a syntax
        // of its own, and `zsh` a file of Shell's.
        let is_name = name.chars().any(char::is_uppercase);
        Language::named(name).or_else(|| Language::from_id(name).filter(|_| !is_name)).unwrap_or_else(|| Language::of_syntax(name.trim()))
    }

    /// The one with this id or name, however it is written.
    fn named(name: &str) -> Option<Language> {
        let name = name.trim();
        let of = |is: &dyn Fn(&Facts) -> bool| Language::ALL.iter().copied().find(|language| is(language.facts()));
        of(&|facts| facts.id.eq_ignore_ascii_case(name)).or_else(|| of(&|facts| facts.name.eq_ignore_ascii_case(name) || facts.coloured().is_some_and(|other| other.eq_ignore_ascii_case(name))))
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
        self.facts().coloured()
    }
}

/// The facts of a syntax without a row, made once for each there is and kept
/// for as long as Murci runs, so that a language is as cheap to pass as ever.
fn unlisted(name: &str) -> &'static Facts {
    static MADE: Mutex<Vec<&'static Facts>> = Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    // By its id too: that is how a file may spell it.
    let id = name.to_lowercase().replace(' ', "-");
    if let Some(facts) = made.iter().find(|facts| facts.id == id) {
        return facts;
    }
    let facts: &'static Facts = Box::leak(Box::new(Facts { name: Box::leak(name.into()), id: Box::leak(id.into()), ..PLAIN }));
    made.push(facts);
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is written of a language in a file is read back as that language.
    #[test]
    fn a_language_is_found_by_its_id_and_by_its_name() {
        let made = Language::of_syntax("Some Commit Message");
        for language in Language::ALL.iter().copied().chain([made]) {
            assert_eq!(Language::called(language.lsp_id()), language);
            assert_eq!(Language::called(language.name()), language);
        }
        assert_eq!(Language::of_syntax("Plain Text"), Language::PlainText);
    }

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
