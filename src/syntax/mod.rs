//! Language registry and the line-indexed highlight map. Nothing here touches
//! app state; it is pure data shared between the UI thread and the highlight
//! worker.
//!
//! Nothing here knows a colour either, apart from the column a window's scheme
//! leaves on a map: the colourer says what each run of text *is*, in scopes,
//! and what that comes to is `user::color_scheme`.

pub mod blocks;
/// Upstream's own syntax tests, which are the only thing that says what these
/// definitions are *supposed* to produce. Tests only — the corpus is not
/// compiled into anything and the editor never reads it.
#[cfg(test)]
pub mod conformance;
pub mod color;
pub mod embed;
pub mod jsdoc;
pub mod markdown;
pub mod signature;
pub mod sublime;
pub mod untangle;
#[cfg(test)]
mod harvest;

use std::path::Path;

use syntect::parsing::Scope;

use crate::state::brackets::Place;
use crate::user::color_scheme::Style;

/// A run of characters within a single line that share a scope, in *character*
/// columns.
///
/// What it is, rather than what colour it is: `scope` indexes
/// [`HighlightMap::stacks`], the distinct scope stacks this window of lines
/// turned out to hold. The colour comes later, from the syntax colours the
/// *window* is wearing — two windows may be wearing two of them, and there is
/// one map per document.
#[derive(Copy, Clone, Debug, Hash)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub scope: u32,
}

/// A run of lines highlighted with a grammar of its own.
///
/// A file is one language, so an ordinary document has no segments at all, and
/// neither does a hover reply — it is markdown from end to end. The install
/// offer is several: its prose is markdown and the command it would run is
/// shell, and each is parsed with its own grammar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Segment {
    pub start_line: usize,
    /// Exclusive, like every other range here.
    pub end_line: usize,
    pub language: Language,
    /// A syntax asked for by name, which beats the language.
    pub name: Option<std::sync::Arc<str>>,
    /// The file the lines are from, whose name picks the syntax the way it
    /// would for the file itself: a tab of results shows lines of many.
    pub path: Option<std::sync::Arc<std::path::Path>>,
    /// The first line as the grammar is given it, column for column, where what
    /// is shown is not something it can read ([`signature::reading`]).
    pub shadow: Option<std::sync::Arc<str>>,
    /// A line read before the first, and never shown.
    pub prelude: Option<&'static str>,
    /// The lines of a documentation comment in `language`, without the comment:
    /// coloured as they are in a file.
    pub comment: bool,
    /// Runs that are something of their own, over what the grammar said.
    /// Disjoint, and sorted by line.
    pub inline: Vec<Inline>,
}

/// A run of characters named outright: a word between backticks in a hover's
/// prose, a heading, a link.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Inline {
    pub line: usize,
    /// Character columns within the line, end exclusive.
    pub start: u32,
    pub end: u32,
    /// The scopes it is in, as a syntax definition writes them.
    pub scopes: &'static str,
    /// The language to read it in, inside those scopes.
    pub code: Option<Language>,
}

/// A run of characters a document wants drawn heavier than the rest, or slanted.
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
    /// Slanted rather than heavier.
    pub slanted: bool,
}

/// A run of characters that means a URL the text does not say.
///
/// Markdown writes `[the docs](https://…)`, and a popup shows the words rather
/// than the target — so the thing you would click has nothing in it to read a
/// URL out of. This is where the target went: the run that is left, and what it
/// points at. Sorted by line, like [`Emphasis`], so a row finds its own by
/// binary search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub line: usize,
    /// Character columns within the line, end exclusive.
    pub start: u32,
    pub end: u32,
    pub url: String,
}

/// Highlights for a *window* of lines, indexed so the editor can look up a
/// visible line in O(1).
///
/// A window rather than a document: colouring is worth exactly what is on
/// screen, so the worker computes the rows the editor asked for and nothing
/// else. A line outside the window has no spans yet — the same answer as a
/// line whose text carries no colour — and asking for one is how the editor
/// discovers it needs a wider window.
#[derive(Default, Debug)]
pub struct HighlightMap {
    /// First line the window describes.
    pub first: usize,
    pub lines: Vec<Box<[Span]>>,
    /// The runs in this window that are prose — a comment, a docstring, the
    /// paragraphs of a markdown file — as the scopes in `language-tool.json` name
    /// them. Empty when the prose checker is off, and computed here because
    /// this is the one place the scope stack exists: asking a second parser
    /// what a character is inside of would be the same work twice.
    ///
    /// Sorted by line, then by column, and disjoint.
    pub prose: Vec<Prose>,
    /// The runs in this window that are a colour, as the `color_scopes`
    /// selector in `settings.json` names them, and the colour each comes to.
    ///
    /// Here for the same reason `prose` is: the scope stack exists exactly
    /// once, during this walk, and asking a second parser where the colours
    /// are would be the same state machine run twice over the same line. It
    /// costs one selector test per token and a parse of the handful that
    /// match, and the value is worked out *here* so that painting a swatch is
    /// a filled rectangle and no arithmetic.
    ///
    /// Empty when no window is showing swatches. Sorted by line, then by
    /// column.
    pub colors: Vec<Colored>,
    /// The distinct scope stacks the spans in this window index — what each
    /// run of characters *is*, in the vocabulary the syntax definitions and
    /// the colour schemes both speak.
    ///
    /// Interned per map rather than per program: a window of lines holds a few
    /// dozen distinct stacks whatever the file, so a span is four bytes and
    /// the table is small enough to carry beside it. Nothing here is shared
    /// with a later map, which is the point — an index means one thing, in one
    /// map, and there is no table on the far side that could have drifted.
    pub stacks: Vec<Box<[Scope]>>,
    /// What those stacks are drawn like, for each scheme that has asked.
    ///
    /// A map belongs to a *document* and the colours belong to a *window*, so
    /// this is where the two meet: one column per distinct palette among the
    /// windows showing the document, which is one column in every ordinary
    /// case. Filled when the map arrives and when a window's scheme changes —
    /// never while painting, where it would be a few thousand selector matches
    /// a frame.
    /// Private, and empty when the worker hands the map over: what a map
    /// *is* comes off the worker, and what it looks like is decided on the UI
    /// thread, where the windows are.
    pub(crate) palettes: Vec<(u64, Vec<Style>)>,
    /// Where the last line's spans stop, in characters, when the colourer
    /// stopped inside it: it reads a long line only as far as the editor draws.
    /// `None` when every line is whole.
    pub cut: Option<usize>,
    /// The lines above `first` that head a block going on into the window,
    /// ascending: a view pins them over its top (`fold::heads`).
    pub above: Vec<(usize, Box<[Span]>)>,
    /// The lines of the window that open a block by their scopes, ascending.
    pub heads: Vec<usize>,
    /// The lines of the window whose text starts in a language that writes its
    /// comments otherwise than the file does, ascending.
    pub comments: Vec<(usize, std::sync::Arc<Comments>)>,
}

/// A run of characters inside a single line that was written for a person to
/// read.
///
/// Which selector said so is not kept. It was, for a report to be able to name
/// the kind of text it was pointed at — and the answer it gave was the term out
/// of `scopes` that matched, which is now `text` or `source comment`: too wide
/// to be an answer to anything. "Stop checking text like this" asks the
/// colourer for the scope stack at that one character instead, which is what
/// the text actually is.
#[derive(Clone, Debug)]
pub struct Prose {
    pub line: usize,
    /// Character columns, end exclusive.
    pub start: u32,
    pub end: u32,
}

/// A run of characters that says a colour, and the colour it says.
///
/// The text is not kept: it is in the rope, at these columns, and a copy here
/// would be one more thing that can disagree with it. What is kept is the
/// [`color::Value`] — the colour itself, and the notation it was written in,
/// which is what the picker writes back with.
#[derive(Copy, Clone, Debug)]
pub struct Colored {
    pub line: usize,
    /// Character columns within the line, end exclusive.
    pub start: u32,
    pub end: u32,
    pub value: color::Value,
}

impl HighlightMap {
    /// The colours this map's scopes come to under one palette, if that
    /// palette has been worked out for it.
    ///
    /// `None` is a map that arrived on the frame a window changed its scheme:
    /// the caller draws it plain rather than in the scheme before last, and the
    /// next frame has the column.
    pub fn palette(&self, key: u64) -> Option<&[Style]> {
        self.palettes
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, colors)| &colors[..])
    }

    /// Work this palette's column out, unless it is already here. Bounded by
    /// the distinct stacks in one window of lines.
    pub fn resolve(
        &mut self,
        key: u64,
        colors: impl FnOnce(&[Box<[Scope]>]) -> Vec<Style>,
    ) {
        if self.palettes.iter().any(|(k, _)| *k == key) {
            return;
        }
        self.palettes.push((key, colors(&self.stacks)));
    }

    /// Forget every column: a scheme was edited, so what is here is what the
    /// file used to say. They are worked out again from the stacks, which is
    /// the half that does not depend on the colours.
    pub fn forget_palettes(&mut self) {
        self.palettes.clear();
    }

    /// The colour runs on one line, as a contiguous slice: they are sorted by
    /// line, so a row finds its own by binary search rather than by a walk of
    /// the window's.
    pub fn colors_on(&self, line: usize) -> &[Colored] {
        let lo = self.colors.partition_point(|c| c.line < line);
        let hi = self.colors[lo..].partition_point(|c| c.line == line);
        &self.colors[lo..lo + hi]
    }

    pub fn line(&self, line: usize) -> &[Span] {
        let spans = match line.checked_sub(self.first) {
            Some(i) => self.lines.get(i),
            None => self.above.iter().find(|(at, _)| *at == line).map(|(_, spans)| spans),
        };
        spans.map(|l| &l[..]).unwrap_or(&[])
    }

    /// What comments are written with on `line`, where that is not what they are
    /// written with in the rest of the file.
    pub fn comments_on(&self, line: usize) -> Option<&Comments> {
        let at = self.comments.binary_search_by_key(&line, |(at, _)| *at).ok()?;
        Some(&self.comments[at].1)
    }

    /// Whether a character is of a string or a comment.
    pub fn place_of(&self, line: usize, column: usize) -> Option<Place> {
        self.stack_at(line, column).map(place_of)
    }

    /// Whether a character is of a string, code written in it included.
    pub fn is_in_string(&self, line: usize, column: usize) -> bool {
        let is_string = |scope: &Scope| NAMED.string.is_prefix_of(*scope) || NAMED.meta_string.is_prefix_of(*scope);
        self.stack_at(line, column).is_some_and(|stack| stack.iter().any(is_string))
    }

    /// The scopes of a character. What is past the last run of a line, which is
    /// what was typed there since, is where that run is.
    fn stack_at(&self, line: usize, column: usize) -> Option<&[Scope]> {
        let spans = self.line(line);
        let past = self.cut.is_some_and(|cut| column >= cut && line + 1 == self.first + self.lines.len());
        let at = spans.partition_point(|span| span.end as usize <= column);
        let span = spans.get(at).or_else(|| spans.last().filter(|_| !past))?;
        self.stacks.get(span.scope as usize).map(|stack| &stack[..])
    }

    /// Whether the two answer for any line in common.
    pub fn overlaps(&self, other: &HighlightMap) -> bool {
        self.first < other.first + other.lines.len() && other.first < self.first + self.lines.len()
    }

    /// Does this map already answer for every line in `first..last`, each as
    /// far as `reach` characters into it?
    pub fn covers(&self, first: usize, last: usize, reach: usize) -> bool {
        let end = self.first + self.lines.len();
        first >= self.first && last <= end && self.cut.is_none_or(|cut| last < end || cut >= reach)
    }
}

struct Named {
    comment: Scope,
    string: Scope,
    meta_string: Scope,
    source: Scope,
    interpolation: Scope,
    regexp: Scope,
}

static NAMED: std::sync::LazyLock<Named> = std::sync::LazyLock::new(|| {
    let scope = |name| Scope::new(name).expect("a scope of ours");
    Named {
        comment: scope("comment"),
        string: scope("string"),
        meta_string: scope("meta.string"),
        source: scope("source"),
        interpolation: scope("meta.interpolation"),
        regexp: scope("source.regexp"),
    }
});

fn place_of(stack: &[Scope]) -> Place {
    let Named { comment, string, meta_string, source, interpolation, regexp } = *NAMED;
    let last = |is: &dyn Fn(Scope) -> bool| stack.iter().rposition(|scope| is(*scope));
    let text = last(&|scope| comment.is_prefix_of(scope) || string.is_prefix_of(scope));
    // A pattern is a language of its own, and text all the same.
    let code = last(&|scope| interpolation.is_prefix_of(scope) || source.is_prefix_of(scope) && !regexp.is_prefix_of(scope));
    match text {
        Some(text) if code.is_none_or(|code| code < text) => Place::Text,
        None if last(&|scope| meta_string.is_prefix_of(scope)).is_none() => Place::Code,
        _ => Place::CodeInString,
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
            "json" | "jsonc" | "webmanifest" | "geojson" | "jsonld" | "code-workspace" | "code-snippets" | "avsc" | "gltf" => Language::Json,
            // Sublime's own files are JSON with comments, but for these.
            sublime if sublime.starts_with("sublime-") && !matches!(sublime, "sublime-syntax" | "sublime-snippet" | "sublime-package") => Language::Json,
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
                Some(".babelrc" | ".swcrc" | ".jshintrc" | ".jscsrc" | "bun.lock" | "Pipfile.lock" | "composer.lock" | "flake.lock") => Language::Json,
                Some("Gemfile" | "Rakefile") => Language::Ruby,
                Some(".bashrc" | ".bash_profile" | ".zshrc" | ".profile") => Language::Bash,
                _ => Language::PlainText,
            },
        }
    }

    /// What a file of it is called, after the dot: read back by `from_path`.
    pub fn extension(self) -> &'static str {
        match self {
            Language::PlainText => "txt",
            Language::Rust => "rs",
            Language::Json => "json",
            Language::JavaScript => "js",
            Language::TypeScript => "ts",
            Language::Tsx => "tsx",
            Language::Python => "py",
            Language::Toml => "toml",
            Language::Html => "html",
            Language::Css => "css",
            Language::Markdown => "md",
            Language::C => "c",
            Language::Cpp => "cpp",
            Language::Go => "go",
            Language::Java => "java",
            Language::CSharp => "cs",
            Language::Ruby => "rb",
            Language::Php => "php",
            Language::Lua => "lua",
            Language::Bash => "sh",
            Language::Yaml => "yaml",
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

    /// JavaScript, or TypeScript in either of its spellings.
    pub fn is_script(self) -> bool {
        matches!(self, Language::JavaScript | Language::TypeScript | Language::Tsx)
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

    /// What a line comment starts with, for the handful of languages this enum
    /// has rows for — and **only** as the fallback for a document the colourer
    /// has not answered about yet. The language's own `.tmPreferences` are the
    /// answer, through [`SyntaxRules`], and they cover three hundred languages
    /// where this covers seventeen. Nothing new belongs here.
    ///
    /// CSS is not in it, and is worth saying out loud: it used to answer `//`,
    /// which is not a comment in CSS in any version of it, and a stylesheet
    /// commented that way silently stops applying. A language whose comment
    /// does not fit "a token at the front of the line" has no answer here at
    /// all — `SyntaxRules::block_comment` is where it is.
    pub fn line_comment(self) -> Option<&'static str> {
        match self {
            Language::Rust
            | Language::JavaScript
            | Language::TypeScript
            | Language::Tsx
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
        Some(match self {
            Language::PlainText => return None,
            Language::Rust => "Rust",
            Language::Json => "JSON",
            Language::JavaScript => "JavaScript",
            Language::TypeScript => "TypeScript",
            // Sublime's own, which is called this. `bat` curates one called
            // `TypeScriptReact` for the same scope, and that one is dropped on
            // the way in because Sublime answers for `source.tsx`.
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
            Language::Bash => "Bash",
            Language::Yaml => "YAML",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    fn stack(text: &str) -> Box<[Scope]> {
        Box::from(text.parse::<syntect::parsing::ScopeStack>().unwrap().as_slice())
    }

    /// JSON goes by many names, and is asked about as JSON under all of them.
    #[test]
    fn json_by_any_name_is_json() {
        for name in ["a.jsonc", "tsconfig.json", "my.code-workspace", ".babelrc", "bun.lock", "Default.sublime-keymap", "app.webmanifest"] {
            assert_eq!(Language::from_path(Path::new(name)), Language::Json, "{name}");
        }
        for name in ["JSON.sublime-syntax", "a.sublime-snippet", "yarn.lock", ".prettierrc"] {
            assert_ne!(Language::from_path(Path::new(name)), Language::Json, "{name}");
        }
    }

    fn red() -> Style {
        Style { fg: Color32::RED, ..Style::default() }
    }

    fn blue() -> Style {
        Style { fg: Color32::BLUE, ..Style::default() }
    }

    fn map_of(stacks: Vec<Box<[Scope]>>) -> HighlightMap {
        HighlightMap {
            first: 0,
            lines: vec![Box::from(Vec::new())],
            stacks,
            ..Default::default()
        }
    }

    /// A map is what the text *is*; a palette is what one set of syntax
    /// colours makes of that. Two of them can be held at once, because one
    /// document can be open in two windows wearing two schemes — and asking
    /// for a third that has not been worked out answers nothing rather than
    /// answering with somebody else's.
    #[test]
    fn a_map_holds_a_column_per_palette_and_invents_none() {
        let mut map = map_of(vec![stack("source.rust"), stack("source.rust keyword")]);
        assert!(map.palette(1).is_none(), "nothing has been worked out yet");

        map.resolve(1, |stacks| vec![red(); stacks.len()]);
        map.resolve(2, |stacks| vec![blue(); stacks.len()]);
        assert_eq!(map.palette(1), Some(&[red(), red()][..]));
        assert_eq!(map.palette(2), Some(&[blue(), blue()][..]));
        assert!(map.palette(3).is_none());
    }

    /// Working one out twice is the ordinary case — every window is asked
    /// about every map — and it has to cost nothing the second time.
    #[test]
    fn a_column_already_worked_out_is_not_worked_out_again() {
        let mut map = map_of(vec![stack("source.rust")]);
        let mut ran = 0;
        for _ in 0..5 {
            map.resolve(1, |stacks| {
                ran += 1;
                vec![red(); stacks.len()]
            });
        }
        assert_eq!(ran, 1);
    }

    /// And a scheme edited on disk drops the lot: what is there is what the
    /// file used to say, whatever it says now.
    #[test]
    fn forgetting_the_palettes_leaves_the_scopes_alone() {
        let mut map = map_of(vec![stack("source.rust")]);
        map.resolve(1, |stacks| vec![red(); stacks.len()]);
        map.forget_palettes();
        assert!(map.palette(1).is_none());
        assert_eq!(map.stacks.len(), 1, "what the text is has not changed");
    }
}

/// What a language calls a comment, and how it indents — the answers that come
/// out of a `.tmPreferences` rather than out of a `.sublime-syntax`.
///
/// Sublime keeps these beside the definitions, one or more per package, and
/// ships them for everything it colours: `build.rs` compiles the lot into a
/// dump beside the syntax set and [`sublime::Syntaxes::rules_for`] answers out
/// of it. That is the whole reason Ctrl+/ knows what a comment is in Zig, Nix,
/// Kotlin, Swift, Elixir, Haskell and three hundred others, where the
/// hand-written table on [`Language::line_comment`] answered for seventeen.
///
/// **Owned strings, resolved on the worker.** The metadata lives with the
/// syntax set, which lives on the highlight worker, and the scope selectors
/// that pick a language's entry out of it are a question only the set can
/// answer. So the worker resolves it once per document per syntax and sends the
/// answer over with the colours; an edit then reads it synchronously, off state
/// it already holds, which is what an edit has to be. The indent patterns
/// travel as their *pattern text* rather than compiled — Oniguruma's `Regex` is
/// neither `Send` nor cheap to hand across a channel — and [`matches_line`]
/// compiles each of them once, on the thread that asks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyntaxRules {
    pub comments: Comments,
    /// A line matching this one opens a block: the line after it is indented
    /// one step further.
    pub increase_indent: Option<String>,
    /// A line matching this one closes a block, so it belongs one step out.
    pub decrease_indent: Option<String>,
    /// A line matching this one indents the next line *and only the next line*:
    /// a braceless `if (x)`, an `else`, a `for` with its body on the line
    /// below. The line after that comes back out to where this one was, which
    /// is the difference between it and `increase_indent` and the whole reason
    /// it is a separate pattern.
    pub bracket_indent: Option<String>,
    /// A line matching this one opens nothing, whatever else it looks like: a
    /// C `if` with its statement already on it, a one-line block.
    pub disable_indent_next_line: Option<String>,
    /// A line matching this one is not part of the indentation at all: a C
    /// preprocessor directive, a `template<…>` header, an ObjC `@end`, a
    /// standalone `/*` or `*/`.
    ///
    /// Not "opens nothing" — that is [`SyntaxRules::disable_indent_next_line`],
    /// which is about a line that *is* code and happens not to open a block.
    /// This one is excluded from the engine: it does not open, it does not
    /// close, and it is not what the line after it takes its indent from. C++'s
    /// pattern says so in its own comment — "they need to be excluded from
    /// indentation engine here".
    ///
    /// **`syntect` could not read it until this fork fixed the spelling.**
    /// `MetadataItems` is `#[serde(rename_all = "camelCase")]` over
    /// `unindented_line_pattern`, which comes to `unindentedLinePattern`, and
    /// the key in every one of these files is `unIndentedLinePattern`, with a
    /// capital I. `KEYS_WE_USE` had the spelling right, so the file was accepted
    /// and that one key dropped in silence: 0 of the 145 scopes in the dump
    /// carried it, against 59 carrying an increase pattern. One
    /// `#[serde(rename)]` in `vendor/syntect/src/parsing/metadata.rs`, and it is
    /// on the branch of patches this fork owes upstream.
    pub unindented_line: Option<String>,
    /// Whether an unclosed `(` on a line indents the line after it —
    /// `indentParens`, a flag rather than a pattern, because no pattern can
    /// count brackets.
    ///
    /// **True for every `source.*` language that does not say otherwise**, and
    /// false for `text.*`, which is Sublime's answer and not a choice made
    /// here: its own `Default` package ships a `.tmPreferences` scoped to bare
    /// `source` carrying `indentParens: true`, and that package is closed —
    /// it is not in `sublimehq/Packages`, so it is not in `.syntaxes/` and
    /// cannot be. `rules_for` supplies it, and the probe that measured it is
    /// `indentation` in `tools/sublime-oracle/`: Rust's `.tmPreferences` is two
    /// brace patterns and nothing else, and ST indents after `foo(a,` in it
    /// and not after `x = [1,`. Plain text, which has no metadata at all,
    /// indents after neither.
    ///
    /// Five files turn it off — Go, Perl, Gomod, Shell and Zsh — and every one
    /// of them has an `increaseIndentPattern` that already says when a paren
    /// matters, more carefully than counting can: Go's excludes a nested
    /// `f(g(a),`, and ST leaves that line's successor where it was.
    pub indent_parens: bool,
    /// The same for `[` — `indentSquareBrackets`, which Sublime's fallback does
    /// *not* turn on. C, JSON and Racket ask for it; nine files mention it and
    /// the other six are turning off something that was already off.
    pub indent_square_brackets: bool,
    /// Whether text arriving in a block keeps the indentation it came with
    /// rather than being reindented line by line — `preserveIndent`.
    ///
    /// False unless the language says, which is Sublime's answer again: its
    /// `Default` package scopes `preserveIndent: true` to `comment`, and the
    /// twelve files that carry it are block comments and heredocs — places
    /// where the indentation is content and reindenting it would be a change to
    /// the file, not to its layout. Read by
    /// [`SyntaxRules::reindent`], which is what Paste And Indent runs over what
    /// it pasted; an ordinary paste never reindents anything.
    ///
    /// **A scope's answer, given per document.** Ours is resolved from the
    /// file's own scope alone (see [`sublime::Syntaxes::rules_for`]), so the
    /// entry a language writes for its heredocs cannot answer for the caret
    /// being in one. The whole-language answer is the one we can have.
    pub preserve_indent: bool,
    /// Whether this file is prose rather than code: its syntax's scope is
    /// under `text.` — Markdown, plain text, reStructuredText, a commit
    /// message — rather than under `source.`.
    ///
    /// Not a `.tmPreferences` key and not about indentation. It is here because
    /// it is the one thing a *file's* scope says that an edit needs
    /// synchronously, and it is what decides whether Return continues a list:
    /// a `-` at the front of a line is an item in prose and is a minus sign,
    /// a sequence entry or a flag in code. YAML in particular reads as a list
    /// and is not one — the line after `- name: foo` is `  image: bar`, not
    /// another `- `.
    ///
    /// **The file's scope, not the caret's.** A `-` list inside a comment in a
    /// C file is not reached by this, and cannot be: what the caret is inside
    /// is the parser's answer and arrives a frame after the keystroke that
    /// needs it (see [`sublime::Syntaxes::rules_for`]).
    pub text_scope: bool,
    /// What a paste into this language does about indentation, when the
    /// language says at all — `indentOnPaste`, whose only value in Sublime's
    /// packages is `simple`, and whose only user is Slim, alongside
    /// `disableIndentCorrections`. A language that asks for `simple` gets the
    /// block shifted to where the caret is and nothing else recomputed, which
    /// is what a language whose indentation is its syntax wants.
    pub indent_on_paste: Option<String>,
}

/// The two lines the indent of a new line is worked out from.
///
/// Two, because [`SyntaxRules::bracket_indent`] is about the line *above* the
/// one the caret is on: it hangs an indent on exactly one line, and knowing
/// whether to come back out means knowing whether that is where this line's
/// indent came from.
pub struct Indenting<'a> {
    /// What the caret leaves behind on its own line — up to the caret, not the
    /// whole line, so Return in the middle of `{ x }` opens a block when the
    /// brace is above the caret and not when it is below it.
    pub line: &'a str,
    /// That line's leading whitespace.
    pub indent: &'a str,
    /// The whole of the line above, and its leading whitespace. `None` at the
    /// top of the document.
    pub above: Option<(&'a str, &'a str)>,
    /// One step of this file's indentation: a tab, or a tab stop of spaces.
    pub step: &'a str,
}

/// What comments are written with at some place of a file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Comments {
    /// What a whole-line comment starts with: `//`, `#`, `--`, `%`, the space
    /// after it included where the language's own preferences have one. The first
    /// is the one written; a line that starts with any of them is a comment.
    pub line: Vec<String>,
    /// Whether that marker belongs at the very start of the line rather than at
    /// the line's indentation — `TM_COMMENT_DISABLE_INDENT`.
    ///
    /// Two languages say yes and both mean it. Fixed-form Fortran's comment
    /// marker is a `C` **in column one** and is nothing anywhere else — a `C`
    /// further along is a variable — and a Makefile wants its `#` at the margin
    /// rather than inside the tab a recipe line begins with. Everywhere else the
    /// marker follows the code it is commenting out, which is what a person
    /// reading the diff expects.
    ///
    /// The **line** marker only, and there is no field for the block one. Ten
    /// languages set the flag on their `/* */` as well — the C family — and in
    /// none of them does the column mean anything to a compiler, so the flag
    /// there is a matter of taste, and the taste it asks for reads
    /// `/*     foo(); */`, with the markers at the margin and the code left
    /// where it was. The line marker is the one where it is load-bearing. What
    /// still keeps the walk honest — the one that works out *which* marker a
    /// flag belongs to, since C's is on its second — is that C's line answer has
    /// to come out `false` while its `TM_COMMENT_DISABLE_INDENT_2` says yes.
    pub line_at_margin: bool,
    /// What wraps a comment that does not run to the end of the line. The
    /// answer for a language that has no line comment at all — CSS, and every
    /// XML dialect.
    pub block: Option<(String, String)>,
}

impl Comments {
    pub fn is_none(&self) -> bool {
        self.line.is_empty() && self.block.is_none()
    }

    /// The line marker to write, without the space some languages put after it.
    pub fn prefix(&self) -> Option<&str> {
        self.line.first().map(|marker| marker.trim_end())
    }

    pub fn pair(&self) -> Option<(&str, &str)> {
        self.block.as_ref().map(|(open, close)| (open.trim(), close.trim()))
    }

    /// How many characters of `text` are the line marker it starts with, in any
    /// case, the longest there is: `rem` and `REM`, `//` and `///`. One that is a
    /// word is not the start of a longer one: `remove` is no comment.
    pub fn marker_on(&self, text: &str) -> Option<usize> {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let starts = |raw: &String| {
            let marker = raw.trim_end();
            let rest = text.get(marker.len()..)?;
            let is_whole = marker.len() == raw.len() || !marker.ends_with(is_word) || !rest.starts_with(is_word);
            (is_whole && text[..marker.len()].eq_ignore_ascii_case(marker)).then(|| marker.chars().count())
        };
        self.line.iter().filter_map(starts).max()
    }
}

impl SyntaxRules {
    /// The indent the line after this one starts with — or `None`, which means
    /// it starts exactly where this one does.
    ///
    /// `None` is the answer for several different things and deliberately does
    /// not distinguish them: this language ships no indentation rules, or it
    /// does and this line opens nothing, or it opens something and
    /// `disableIndentNextLinePattern` says otherwise. All of them come to "carry
    /// the indent down", which is what the editor did before any of this and
    /// what a plain text file wants.
    ///
    /// It goes deeper for a line that opens a block, and **back out** for the
    /// line after one that only hung an indent — a braceless `if (x)` indents
    /// its statement and nothing after it. Coming back out is the one place a
    /// pattern of the language moves an indent *left*; `decreaseIndentPattern`
    /// is about the line being typed rather than the next one, and its one
    /// caller is Return pressed between a brace pair
    /// ([`SyntaxRules::closes_block`]).
    pub fn indent_after(&self, at: &Indenting<'_>) -> Option<String> {
        let matches = |pattern: &Option<String>, line: &str| {
            pattern.as_deref().is_some_and(|p| matches_line(p, line))
        };
        let deeper = || Some(format!("{}{}", at.indent, at.step));

        // A line outside the indentation entirely — a `#define`, a `template<…>`
        // header — is answered as if it were not there: the question is put to
        // the line above instead, which is what `unIndentedLinePattern` means by
        // "excluded from indentation engine". So `void f() {` followed by a
        // `#define` still indents the body, and a `#define` after a plain
        // statement leaves the next line where that statement was.
        //
        // One line of history is all `Indenting` carries, so this looks up
        // exactly one: a run of directives answers from the last of them. That
        // is the same shape as everything else here — the editor asks about the
        // caret's line and the one above it, and nothing walks the document.
        if matches(&self.unindented_line, at.line) {
            let (above, above_indent) = at.above?;
            return self.indent_after(&Indenting {
                line: above,
                indent: above_indent,
                above: None,
                step: at.step,
            });
        }

        // "This line opens nothing, whatever else it looks like", asked before
        // the patterns that say it does.
        if matches(&self.disable_indent_next_line, at.line) {
            return None;
        }
        if self.opens_block(at.line) {
            return deeper();
        }

        // Nothing about this line asks for an indent, so the question is
        // whether the one it *has* was hung on it by the line above — a
        // braceless `if (x)` — in which case this is where it comes back out.
        let (above, above_indent) = at.above?;
        if !matches(&self.bracket_indent, above) {
            return None;
        }
        // A line that opens a block outright is not hanging anything: `if (x) {`
        // matches both patterns in some languages, and the brace wins.
        if matches(&self.increase_indent, above) {
            return None;
        }
        // And only when this line's indent is exactly the one that hang would
        // have produced. Anything else the user typed themselves, and undoing
        // somebody's own indentation because of a pattern two lines up is worse
        // than leaving a braceless `if` one step in.
        match at.indent == format!("{above_indent}{}", at.step) {
            true => Some(above_indent.to_string()),
            false => None,
        }
    }

    /// Does `line` open a block — either outright, or by hanging an indent on
    /// the line after it?
    ///
    /// The question `indent_after` asks of the caret's line and `dedent_on_type`
    /// asks of the line above: they need the same answer and it is one place.
    pub fn opens_block(&self, line: &str) -> bool {
        // Never, for a line the language excludes from its indentation:
        // `#define FOO {` is a macro, not a block, and C++'s
        // `unIndentedLinePattern` is what says so.
        if self.is_unindented(line) {
            return false;
        }
        if self.leaves_bracket_open(line) {
            return true;
        }
        [self.increase_indent.as_deref(), self.bracket_indent.as_deref()]
            .into_iter()
            .flatten()
            .any(|pattern| matches_line(pattern, line))
    }

    /// Does this line leave a bracket open that the language indents for?
    ///
    /// The half of Sublime's indentation that is not a pattern: a pattern
    /// cannot count, so `(` and `[` are flags — [`SyntaxRules::indent_parens`]
    /// and [`SyntaxRules::indent_square_brackets`] — and the counting is here.
    /// Net over the whole line, so `f(g(a),` leaves one open and `foo(a);`
    /// leaves none.
    ///
    /// **Nothing here knows what is a string or a comment**, and that is
    /// Sublime's behaviour rather than a corner cut: measured, ST indents after
    /// `foo( // why` in Java and in Go. Knowing would mean the caret's scope
    /// stack, which is the parser's answer and arrives a frame later than the
    /// keystroke that needs it.
    fn leaves_bracket_open(&self, line: &str) -> bool {
        let unclosed = |open: char, close: char| {
            let mut depth = 0i32;
            for c in line.chars() {
                match c {
                    c if c == open => depth += 1,
                    c if c == close => depth -= 1,
                    _ => {}
                }
            }
            depth > 0
        };
        (self.indent_parens && unclosed('(', ')'))
            || (self.indent_square_brackets && unclosed('[', ']'))
    }

    /// Is this line outside the language's indentation altogether?
    ///
    /// See [`SyntaxRules::unindented_line`]. Asked in three places — before
    /// opening a block, before closing one, and at the top of `indent_after` —
    /// because "excluded from the engine" has to mean all three or it means
    /// nothing.
    pub fn is_unindented(&self, line: &str) -> bool {
        self.unindented_line
            .as_deref()
            .is_some_and(|p| matches_line(p, line))
    }

    /// The indentation a block of text takes when it lands in this language —
    /// what Paste And Indent runs over what it pasted.
    ///
    /// Two answers, and the language picks which: with
    /// [`SyntaxRules::preserve_indent`] — or an `indentOnPaste` of `simple` —
    /// the block keeps the shape it arrived with and is only *moved*, its own
    /// outermost line landing at `base`; otherwise every line is worked out
    /// from the patterns, which is what Sublime's `reindent` does and what its
    /// own probe measured: a flat Go block comes back as 0, 4, 4, 8, 4, 0.
    ///
    /// The first line is left alone either way. It lands where the caret is,
    /// which is a place the user picked and this has no business moving.
    ///
    /// Bounded by the paste, not by the document: nothing here reads a line the
    /// user did not just hand over.
    pub fn reindent(&self, block: &str, base: &str, step: &str) -> String {
        // A line's own indentation, and what it says without it. A blank line
        // stays blank — trailing whitespace on an empty line is not indentation
        // and following it down the block would leave it everywhere.
        let split = |line: &str| -> (String, String) {
            let content = line.trim_start_matches([' ', '\t']);
            (
                line[..line.len() - content.len()].to_string(),
                content.to_string(),
            )
        };
        // CRLF is the file's business and the caller's: a `\r` at the end of a
        // line is carried across untouched, so a block copied out of a CRLF
        // file does not come back with its terminators rewritten.
        let lines: Vec<&str> = block.split('\n').collect();
        let preserve = self.preserve_indent || self.indent_on_paste.as_deref() == Some("simple");

        // What every line of the block shares, which is the part that means
        // "where this text used to live" rather than "how it is laid out".
        // The first line is excluded: it was copied from after somebody's
        // caret as often as from the start of a line.
        let common: Option<String> = preserve
            .then(|| {
                lines
                    .iter()
                    .skip(1)
                    .filter(|line| !line.trim().is_empty())
                    .map(|line| split(line).0)
                    .reduce(|a, b| {
                        let keep = a
                            .chars()
                            .zip(b.chars())
                            .take_while(|(x, y)| x == y)
                            .count();
                        a[..a
                            .char_indices()
                            .nth(keep)
                            .map(|(at, _)| at)
                            .unwrap_or(a.len())]
                            .to_string()
                    })
            })
            .flatten();

        let mut out = String::new();
        let mut indent = base.to_string();
        for (n, line) in lines.iter().enumerate() {
            let (own, content) = split(line);
            let (content, ending) = match content.strip_suffix('\r') {
                Some(rest) => (rest.to_string(), "\r"),
                None => (content, ""),
            };
            if n > 0 {
                out.push('\n');
            }
            if content.is_empty() {
                out.push_str(ending);
                continue;
            }
            // A line the language keeps out of its indentation — a `#define`,
            // a `template<…>` — is left exactly as it was, and does not move
            // the indent the lines after it take. That is what "excluded from
            // the indentation engine" has to mean here as well.
            if self.is_unindented(&content) {
                out.push_str(&own);
                out.push_str(&content);
                out.push_str(ending);
                continue;
            }
            let here = match (n, preserve) {
                // Where the caret already is.
                (0, _) => String::new(),
                // Moved, not reindented: what this line had beyond what the
                // whole block had, hung off the caret's indent.
                (_, true) => {
                    let extra = common
                        .as_deref()
                        .and_then(|common| own.strip_prefix(common))
                        .unwrap_or(&own);
                    format!("{base}{extra}")
                }
                (_, false) => match self.closes_block(&content) {
                    true => outdent(&indent, step),
                    false => indent.clone(),
                },
            };
            out.push_str(&here);
            out.push_str(&content);
            out.push_str(ending);
            // The line after this one, for the arm that works them out. The
            // first line counts here even though its own indent was left
            // alone: an opening brace on it opens a block whatever column it
            // is in.
            if !preserve {
                let from = match n {
                    0 => base.to_string(),
                    _ => here,
                };
                indent = match self.opens_block(&content) {
                    true => format!("{from}{step}"),
                    false => from,
                };
            }
        }
        out
    }

    /// Does `line` close a block — a `}` or an `end` that belongs one step out
    /// of the line above it?
    pub fn closes_block(&self, line: &str) -> bool {
        if self.is_unindented(line) {
            return false;
        }
        self.decrease_indent
            .as_deref()
            .is_some_and(|p| matches_line(p, line))
    }
}

/// One step back out of `indent`, or nothing when there is nowhere to go.
///
/// By what the step *is* rather than by width: a file indented with tabs takes
/// a tab off, and one indented with four spaces takes four. Anything else at
/// the end of the indent — the odd space in a block somebody aligned by hand —
/// is left, because guessing at it is how a reindent eats a column.
fn outdent(indent: &str, step: &str) -> String {
    match indent.strip_suffix(step) {
        Some(shorter) => shorter.to_string(),
        None => indent.to_string(),
    }
}

/// Does one of a language's indent patterns match this line?
///
/// The patterns are Oniguruma, out of a plist somebody wrote by hand, so a
/// pattern that will not compile has to be an answer rather than a panic: it is
/// checked once and remembered as "no". Compiled once per pattern per thread —
/// a document has at most four of them and they are asked about one line at a
/// time, which is the whole of what pressing Return costs.
fn matches_line(pattern: &str, line: &str) -> bool {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use syntect::parsing::Regex;

    thread_local! {
        static COMPILED: RefCell<HashMap<String, Option<Regex>>> = RefCell::new(HashMap::new());
    }
    COMPILED.with(|cache| {
        // Looked up before it is inserted, so the ordinary call — the pattern is
        // already here, because it was here the last time Return was pressed —
        // does not allocate a `String` to find that out. `entry` would.
        if let Some(regex) = cache.borrow().get(pattern) {
            return regex.as_ref().is_some_and(|regex| regex.is_match(line));
        }
        let compiled = match Regex::try_compile(pattern) {
            None => Some(Regex::new(pattern.to_string())),
            Some(e) => {
                eprintln!("indent pattern {pattern:?}: {e}");
                None
            }
        };
        let answer = compiled.as_ref().is_some_and(|regex| regex.is_match(line));
        cache.borrow_mut().insert(pattern.to_string(), compiled);
        answer
    })
}
