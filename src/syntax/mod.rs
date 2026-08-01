//! Language registry, highlight styles and the line-indexed highlight map.
//! Nothing here touches app state; it is pure data shared between the UI thread
//! and the highlight worker.

pub mod markdown;

use std::path::Path;

/// Semantic style slot. The theme maps these to colors; the highlight worker
/// maps tree-sitter capture names to these.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Style {
    #[default]
    Default,
    Keyword,
    Function,
    Type,
    String,
    Number,
    Comment,
    Constant,
    Variable,
    Property,
    Operator,
    Punctuation,
    Attribute,
    Constructor,
    Namespace,
    Label,
    Escape,
}

/// Map a tree-sitter capture name to a style slot by longest-prefix match.
pub fn style_for_capture(name: &str) -> Style {
    // Ordered longest/most-specific first so the first hit is the best hit.
    const TABLE: &[(&str, Style)] = &[
        ("function.macro", Style::Attribute),
        ("function.method", Style::Function),
        ("function.builtin", Style::Function),
        ("function", Style::Function),
        ("method", Style::Function),
        ("constructor", Style::Constructor),
        ("keyword", Style::Keyword),
        ("conditional", Style::Keyword),
        ("repeat", Style::Keyword),
        ("include", Style::Keyword),
        ("storageclass", Style::Keyword),
        ("exception", Style::Keyword),
        ("type.builtin", Style::Type),
        ("type", Style::Type),
        ("class", Style::Type),
        ("struct", Style::Type),
        ("enum", Style::Type),
        ("interface", Style::Type),
        ("string.escape", Style::Escape),
        ("string.special", Style::Escape),
        ("escape", Style::Escape),
        ("string", Style::String),
        ("character", Style::String),
        ("number", Style::Number),
        ("float", Style::Number),
        ("boolean", Style::Constant),
        ("comment", Style::Comment),
        ("constant.builtin", Style::Constant),
        ("constant", Style::Constant),
        ("variable.builtin", Style::Constant),
        ("variable.parameter", Style::Variable),
        ("variable.member", Style::Property),
        ("variable", Style::Variable),
        ("parameter", Style::Variable),
        ("property", Style::Property),
        ("field", Style::Property),
        ("attribute", Style::Attribute),
        ("annotation", Style::Attribute),
        ("decorator", Style::Attribute),
        ("namespace", Style::Namespace),
        ("module", Style::Namespace),
        ("label", Style::Label),
        ("tag", Style::Type),
        ("operator", Style::Operator),
        ("punctuation", Style::Punctuation),
        ("delimiter", Style::Punctuation),
    ];
    for (prefix, style) in TABLE {
        if name == *prefix || name.starts_with(&format!("{prefix}.")) {
            return *style;
        }
    }
    Style::Default
}

/// A styled run of characters within a single line, in *character* columns.
#[derive(Copy, Clone, Debug)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub style: Style,
}

/// A run of lines highlighted with a grammar of its own.
///
/// A file is one language, so an ordinary document has no segments at all, and
/// neither does a hover reply — it is markdown from end to end. The install
/// offer is several: its prose is markdown and the command it would run is
/// shell, and each is parsed with its own grammar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub start_line: usize,
    /// Exclusive, like every other range here.
    pub end_line: usize,
    pub language: Language,
}

/// A run of characters a document wants drawn heavier than the rest.
///
/// Nothing a grammar produces — it is what a hover's `**bold**` leaves behind
/// once the markers themselves are gone. Sorted by line, so the rows on screen
/// find theirs by binary search rather than by a walk.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Emphasis {
    pub line: usize,
    /// Character columns within the line, end exclusive.
    pub start: u32,
    pub end: u32,
}

/// Highlights indexed by line so the editor can look up a visible line in O(1).
#[derive(Default, Debug)]
pub struct HighlightMap {
    pub lines: Vec<Box<[Span]>>,
}

impl HighlightMap {
    pub fn line(&self, line: usize) -> &[Span] {
        self.lines.get(line).map(|l| &l[..]).unwrap_or(&[])
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum Language {
    #[default]
    PlainText,
    Rust,
    Json,
    JavaScript,
    TypeScript,
    Tsx,
    Python,
    Toml,
    Html,
    Css,
    Markdown,
    C,
    Cpp,
    Go,
    Java,
    CSharp,
    Ruby,
    Php,
    Lua,
    Bash,
    Yaml,
}

impl Language {
    pub const ALL: &'static [Language] = &[
        Language::PlainText,
        Language::Rust,
        Language::Json,
        Language::JavaScript,
        Language::TypeScript,
        Language::Tsx,
        Language::Python,
        Language::Toml,
        Language::Html,
        Language::Css,
        Language::Markdown,
        Language::C,
        Language::Cpp,
        Language::Go,
        Language::Java,
        Language::CSharp,
        Language::Ruby,
        Language::Php,
        Language::Lua,
        Language::Bash,
        Language::Yaml,
    ];

    pub fn from_path(path: &Path) -> Language {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Language::Rust,
            "json" | "jsonc" => Language::Json,
            "js" | "jsx" | "mjs" | "cjs" => Language::JavaScript,
            "ts" | "mts" | "cts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "py" | "pyi" => Language::Python,
            "toml" => Language::Toml,
            "html" | "htm" => Language::Html,
            "css" | "scss" => Language::Css,
            "md" | "markdown" => Language::Markdown,
            "c" | "h" => Language::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Language::Cpp,
            "go" => Language::Go,
            "java" => Language::Java,
            "cs" => Language::CSharp,
            "rb" | "rake" | "gemspec" => Language::Ruby,
            "php" => Language::Php,
            "lua" => Language::Lua,
            "sh" | "bash" | "zsh" => Language::Bash,
            "yml" | "yaml" => Language::Yaml,
            _ => match path.file_name().and_then(|n| n.to_str()) {
                Some("Cargo.lock") => Language::Toml,
                Some("Gemfile" | "Rakefile") => Language::Ruby,
                Some(".bashrc" | ".bash_profile" | ".zshrc" | ".profile") => Language::Bash,
                _ => Language::PlainText,
            },
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Language::PlainText => "Plain Text",
            Language::Rust => "Rust",
            Language::Json => "JSON",
            Language::JavaScript => "JavaScript",
            Language::TypeScript => "TypeScript",
            Language::Tsx => "TSX",
            Language::Python => "Python",
            Language::Toml => "TOML",
            Language::Html => "HTML",
            Language::Css => "CSS",
            Language::Markdown => "Markdown",
            Language::C => "C",
            Language::Cpp => "C++",
            Language::Go => "Go",
            Language::Java => "Java",
            Language::CSharp => "C#",
            Language::Ruby => "Ruby",
            Language::Php => "PHP",
            Language::Lua => "Lua",
            Language::Bash => "Shell",
            Language::Yaml => "YAML",
        }
    }

    /// LSP `languageId`.
    pub fn lsp_id(self) -> &'static str {
        match self {
            Language::PlainText => "plaintext",
            Language::Rust => "rust",
            Language::Json => "json",
            Language::JavaScript => "javascript",
            Language::TypeScript => "typescript",
            Language::Tsx => "typescriptreact",
            Language::Python => "python",
            Language::Toml => "toml",
            Language::Html => "html",
            Language::Css => "css",
            Language::Markdown => "markdown",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Go => "go",
            Language::Java => "java",
            Language::CSharp => "csharp",
            Language::Ruby => "ruby",
            Language::Php => "php",
            Language::Lua => "lua",
            Language::Bash => "shellscript",
            Language::Yaml => "yaml",
        }
    }

    /// Inverse of [`Language::lsp_id`]: what a config file — or a markdown code
    /// fence — spells a language. The aliases matter because a hover reply
    /// labels its code block the way a human would (` ```ts `, ` ```sh `), and
    /// a block we cannot name is a block we cannot colour.
    pub fn from_id(id: &str) -> Option<Language> {
        let id = id.trim().to_ascii_lowercase();
        let alias = match id.as_str() {
            "js" | "jsx" | "node" | "javascriptreact" => Language::JavaScript,
            "ts" => Language::TypeScript,
            "tsx" => Language::Tsx,
            "py" | "python3" => Language::Python,
            "rs" => Language::Rust,
            "md" => Language::Markdown,
            "yml" => Language::Yaml,
            "sh" | "bash" | "zsh" | "shell" | "console" => Language::Bash,
            "c++" | "cxx" | "hpp" => Language::Cpp,
            "h" => Language::C,
            "cs" | "c#" => Language::CSharp,
            "rb" => Language::Ruby,
            "text" | "txt" => Language::PlainText,
            _ => {
                return Language::ALL.iter().copied().find(|l| l.lsp_id() == id);
            }
        };
        Some(alias)
    }

    pub fn line_comment(self) -> Option<&'static str> {
        match self {
            Language::Rust
            | Language::JavaScript
            | Language::TypeScript
            | Language::Tsx
            | Language::Css
            | Language::C
            | Language::Cpp
            | Language::Go
            | Language::Java
            | Language::CSharp
            | Language::Php => Some("//"),
            Language::Python
            | Language::Toml
            | Language::Ruby
            | Language::Bash
            | Language::Yaml => Some("#"),
            Language::Lua => Some("--"),
            _ => None,
        }
    }

    /// Grammar + highlight query source, if we have one compiled in.
    pub fn grammar(self) -> Option<(tree_sitter::Language, &'static str)> {
        use tree_sitter::Language as L;
        match self {
            Language::PlainText => None,
            Language::Rust => Some((
                L::new(tree_sitter_rust::LANGUAGE),
                tree_sitter_rust::HIGHLIGHTS_QUERY,
            )),
            Language::Json => Some((
                L::new(tree_sitter_json::LANGUAGE),
                tree_sitter_json::HIGHLIGHTS_QUERY,
            )),
            Language::JavaScript => Some((
                L::new(tree_sitter_javascript::LANGUAGE),
                tree_sitter_javascript::HIGHLIGHT_QUERY,
            )),
            Language::Python => Some((
                L::new(tree_sitter_python::LANGUAGE),
                tree_sitter_python::HIGHLIGHTS_QUERY,
            )),
            Language::Toml => Some((
                L::new(tree_sitter_toml_ng::LANGUAGE),
                tree_sitter_toml_ng::HIGHLIGHTS_QUERY,
            )),
            Language::Html => Some((
                L::new(tree_sitter_html::LANGUAGE),
                tree_sitter_html::HIGHLIGHTS_QUERY,
            )),
            Language::Css => Some((
                L::new(tree_sitter_css::LANGUAGE),
                tree_sitter_css::HIGHLIGHTS_QUERY,
            )),
            Language::Markdown => Some((
                L::new(tree_sitter_md::LANGUAGE),
                tree_sitter_md::HIGHLIGHT_QUERY_BLOCK,
            )),
            Language::TypeScript => Some((
                L::new(tree_sitter_typescript::LANGUAGE_TYPESCRIPT),
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
            )),
            Language::Tsx => Some((
                L::new(tree_sitter_typescript::LANGUAGE_TSX),
                tree_sitter_typescript::HIGHLIGHTS_QUERY,
            )),
            Language::C => Some((
                L::new(tree_sitter_c::LANGUAGE),
                tree_sitter_c::HIGHLIGHT_QUERY,
            )),
            Language::Cpp => Some((
                L::new(tree_sitter_cpp::LANGUAGE),
                tree_sitter_cpp::HIGHLIGHT_QUERY,
            )),
            Language::Go => Some((
                L::new(tree_sitter_go::LANGUAGE),
                tree_sitter_go::HIGHLIGHTS_QUERY,
            )),
            Language::Java => Some((
                L::new(tree_sitter_java::LANGUAGE),
                tree_sitter_java::HIGHLIGHTS_QUERY,
            )),
            Language::CSharp => Some((
                L::new(tree_sitter_c_sharp::LANGUAGE),
                tree_sitter_c_sharp::HIGHLIGHTS_QUERY,
            )),
            Language::Ruby => Some((
                L::new(tree_sitter_ruby::LANGUAGE),
                tree_sitter_ruby::HIGHLIGHTS_QUERY,
            )),
            Language::Php => Some((
                L::new(tree_sitter_php::LANGUAGE_PHP),
                tree_sitter_php::HIGHLIGHTS_QUERY,
            )),
            Language::Lua => Some((
                L::new(tree_sitter_lua::LANGUAGE),
                tree_sitter_lua::HIGHLIGHTS_QUERY,
            )),
            Language::Bash => Some((
                L::new(tree_sitter_bash::LANGUAGE),
                tree_sitter_bash::HIGHLIGHT_QUERY,
            )),
            Language::Yaml => Some((
                L::new(tree_sitter_yaml::LANGUAGE),
                tree_sitter_yaml::HIGHLIGHTS_QUERY,
            )),
        }
    }
}
