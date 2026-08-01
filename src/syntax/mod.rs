//! Language registry, highlight styles and the line-indexed highlight map.
//!
//! Nothing here touches app state; it is pure data shared between the UI thread
//! and the highlight worker.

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
    Python,
    Toml,
    Html,
    Css,
    Markdown,
}

impl Language {
    pub const ALL: &'static [Language] = &[
        Language::PlainText,
        Language::Rust,
        Language::Json,
        Language::JavaScript,
        Language::Python,
        Language::Toml,
        Language::Html,
        Language::Css,
        Language::Markdown,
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
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" => Language::JavaScript,
            "py" | "pyi" => Language::Python,
            "toml" => Language::Toml,
            "html" | "htm" => Language::Html,
            "css" | "scss" => Language::Css,
            "md" | "markdown" => Language::Markdown,
            _ => match path.file_name().and_then(|n| n.to_str()) {
                Some("Cargo.lock") => Language::Toml,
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
            Language::Python => "Python",
            Language::Toml => "TOML",
            Language::Html => "HTML",
            Language::Css => "CSS",
            Language::Markdown => "Markdown",
        }
    }

    /// LSP `languageId`.
    pub fn lsp_id(self) -> &'static str {
        match self {
            Language::PlainText => "plaintext",
            Language::Rust => "rust",
            Language::Json => "json",
            Language::JavaScript => "javascript",
            Language::Python => "python",
            Language::Toml => "toml",
            Language::Html => "html",
            Language::Css => "css",
            Language::Markdown => "markdown",
        }
    }

    /// Inverse of [`Language::lsp_id`]: what a config file spells a language.
    pub fn from_id(id: &str) -> Option<Language> {
        Language::ALL
            .iter()
            .copied()
            .find(|l| l.lsp_id() == id.to_ascii_lowercase())
    }

    pub fn line_comment(self) -> Option<&'static str> {
        match self {
            Language::Rust | Language::JavaScript | Language::Css => Some("//"),
            Language::Python | Language::Toml => Some("#"),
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
        }
    }
}
