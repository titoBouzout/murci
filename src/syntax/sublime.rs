//! The Sublime Text syntax engine: the set of `.sublime-syntax` definitions,
//! how a document is matched to one, and how a scope stack becomes a [`Style`].
//!
//! Nothing here touches app state. The set is built once on the highlight
//! worker and read from there — it is immutable after construction, so there is
//! no lock and nothing to keep in sync.
//!
//! Why Sublime definitions rather than grammars: they are line-oriented state
//! machines. Highlighting a line needs only the state the previous line left
//! behind, so the worker can checkpoint that state every few lines and colour a
//! viewport without looking at the rest of the file — which is exactly the rule
//! the rest of this editor is written to. They also carry their own embedding
//! (`<script>` inside HTML, a fenced block inside markdown, HTML around
//! `<?php`), so a composed file costs no extra machinery here.

use std::collections::HashMap;
use std::path::Path;

use syntect::highlighting::ScopeSelector;
use syntect::parsing::{Scope, ScopeStack, SyntaxReference, SyntaxSet};

use super::{Language, Style};

/// Every syntax the editor can colour with: the definitions curated by the
/// `bat` project, plus anything the user dropped in their own folder.
pub struct Syntaxes {
    set: SyntaxSet,
}

impl Syntaxes {
    /// Built once, on the worker. The dump the built-in set is read from
    /// costs a couple of milliseconds — but *merging* the user's folder into
    /// it costs around four hundred, whether that folder holds a definition or
    /// a hundred: `into_builder` unlinks every context in the built-in set and
    /// `build` links all two hundred syntaxes again. That is paid before the
    /// first line of the first file can be coloured, which is the file the
    /// user is looking at while the editor starts.
    ///
    /// So the folder is looked at before it is merged, and the usual folder —
    /// the README the install writes into it, and nothing else — keeps the set
    /// that was read in two milliseconds. Somebody who has dropped a
    /// definition in still pays the rebuild: their definition is the one that
    /// must win, and colouring the file with the built-in one first would be
    /// showing them a colour we already know is not theirs.
    pub fn load() -> Syntaxes {
        let set = two_face::syntax::extra_newlines();
        let Some(dir) = user_syntaxes_dir().filter(|dir| has_definitions(dir)) else {
            return Syntaxes { set };
        };
        let mut builder = set.into_builder();
        let set = match builder.add_from_folder(&dir, true) {
            Ok(()) => builder.build(),
            Err(e) => {
                eprintln!("syntaxes in {}: {e}", dir.display());
                // A broken user file must not cost the built-in set.
                two_face::syntax::extra_newlines()
            }
        };
        Syntaxes { set }
    }

    pub fn set(&self) -> &SyntaxSet {
        &self.set
    }

    /// Every syntax in the set, by name, in alphabetical order.
    ///
    /// Sent to the UI thread once when the set is built, because that is the
    /// only thread the set lives on: the status bar's menu has to be able to
    /// list what the colourer can actually do, and around two hundred short
    /// names is a list, not a walk of anything. Definitions the user dropped in
    /// are in it like any other — they were loaded into the same set.
    pub fn names(&self) -> Vec<std::sync::Arc<str>> {
        let mut names: Vec<std::sync::Arc<str>> = self
            .set
            .syntaxes()
            .iter()
            // Not the ones a definition marks `hidden`. Those are the pieces
            // other definitions `include` — the regular expression inside a
            // JavaScript file, the string inside a shell script — and they are
            // hidden precisely because nobody ever means to colour a *file*
            // with one. Sublime's own syntax menu leaves them out for the same
            // reason. Nothing else is filtered: a definition that says it can
            // colour a file is offered, however obscure the file.
            .filter(|s| !s.hidden)
            .map(|s| std::sync::Arc::from(s.name.as_str()))
            .collect();
        names.sort_unstable_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
        names.dedup();
        names
    }

    /// Which syntax colours this document.
    ///
    /// A syntax named outright wins over everything: it is somebody saying
    /// "colour this as Perl", either about this one file from the status bar's
    /// menu or about every file with this extension. Nothing else here is a
    /// statement about *this* set — the `Language` enum knows twenty names and
    /// the set knows two hundred — so a name that answers to nothing falls
    /// through to the guessing below rather than leaving the file uncoloured.
    ///
    /// Then a language the user chose — the Language menu picked it, or a hover
    /// reply tagged its code fence — because either is a statement rather than
    /// a guess. A language merely read back off the file name is not a choice,
    /// and there the file name is the more specific of the two: `.scss` is CSS
    /// to the language server and SCSS to the colourer. Then the first line,
    /// which is how `#!/usr/bin/env python` with no extension gets coloured.
    /// Falling through all of it is plain text, never nothing.
    pub fn resolve(
        &self,
        chosen: Option<&str>,
        language: Language,
        path: Option<&Path>,
        first_line: &str,
    ) -> &SyntaxReference {
        if let Some(syntax) = chosen.and_then(|name| self.set.find_syntax_by_name(name)) {
            return syntax;
        }
        let by_name = || {
            language
                .syntax_name()
                .and_then(|name| self.set.find_syntax_by_name(name))
        };
        let deliberate = path.map(Language::from_path) != Some(language);
        if deliberate && language != Language::PlainText {
            if let Some(syntax) = by_name() {
                return syntax;
            }
        }
        if let Some(path) = path {
            // The whole file name first, so `Cargo.lock` and `.bashrc` are
            // matched by name rather than by a suffix that means nothing.
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if let Some(syntax) = self
                .set
                .find_syntax_by_extension(name)
                .or_else(|| self.set.find_syntax_by_extension(ext))
            {
                return syntax;
            }
        }
        if let Some(syntax) = by_name() {
            return syntax;
        }
        self.set
            .find_syntax_by_first_line(first_line)
            .unwrap_or_else(|| self.set.find_syntax_plain_text())
    }
}

/// Where a user drops `.sublime-syntax` files of their own. A language the
/// editor has never heard of is a file copied into a folder, not a rebuild.
pub fn user_syntaxes_dir() -> Option<std::path::PathBuf> {
    crate::user::dir().map(|d| d.join("syntaxes"))
}

/// Is there anything in there to merge?
///
/// Recursive because `add_from_folder` is — a definition lives at
/// `Packages/<Package>/<Name>.sublime-syntax` — but it stops at the first one
/// it finds, so the answer is one `read_dir` in the ordinary case and never a
/// walk of the folder. A symlinked directory is not followed: `file_type` on a
/// directory entry describes the link itself, so a folder pointed at its own
/// parent cannot make this loop.
fn has_definitions(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "sublime-syntax") {
            return true;
        }
        entry.file_type().is_ok_and(|t| t.is_dir()) && has_definitions(&path)
    })
}

/// A scope selector and the style slot it claims.
///
/// Read as TextMate reads them: the most specific selector that matches the
/// token's scope stack wins, measured by [`ScopeStack::does_match`], so order
/// in this table is documentation rather than precedence.
const RULES: &[(&str, Style)] = &[
    // Prose and literals.
    ("comment", Style::Comment),
    // The `//` and the `/*` belong to the comment they open, not to the pile
    // of punctuation — a comment reads as one thing or it reads as noise.
    ("comment punctuation", Style::Comment),
    ("string", Style::String),
    ("string punctuation", Style::String),
    ("constant.character.escape", Style::Escape),
    ("constant.other.placeholder", Style::Escape),
    ("string.regexp", Style::Escape),
    ("constant.numeric", Style::Number),
    ("constant", Style::Constant),
    ("support.constant", Style::Constant),
    ("entity.name.constant", Style::Constant),
    // `self`, `this`, `super`: spelled like a variable, meant like a keyword.
    ("variable.language", Style::Constant),
    // Keywords and operators.
    ("keyword", Style::Keyword),
    ("keyword.operator", Style::Operator),
    // `function`, `var`, `class`, `const` are all `storage.type` in Sublime's
    // vocabulary, so storage reads as a keyword — except where it names a
    // primitive, which reads as a type.
    ("storage", Style::Keyword),
    ("storage.type.primitive", Style::Type),
    // Types.
    ("entity.name.type", Style::Type),
    ("entity.name.class", Style::Type),
    ("entity.name.struct", Style::Type),
    ("entity.name.enum", Style::Type),
    ("entity.name.interface", Style::Type),
    ("entity.name.trait", Style::Type),
    ("entity.name.union", Style::Type),
    ("entity.other.inherited-class", Style::Type),
    ("support.type", Style::Type),
    ("support.class", Style::Type),
    ("entity.name.tag", Style::Type),
    // Callables.
    ("entity.name.function", Style::Function),
    ("entity.name.method", Style::Function),
    ("support.function", Style::Function),
    ("variable.function", Style::Function),
    ("meta.function-call variable.function", Style::Function),
    // Names.
    ("entity.name.namespace", Style::Namespace),
    ("support.module", Style::Namespace),
    ("entity.name.label", Style::Label),
    ("entity.name.impl", Style::Constructor),
    ("entity.other.attribute-name", Style::Attribute),
    ("variable.annotation", Style::Attribute),
    ("meta.annotation", Style::Attribute),
    ("variable.parameter", Style::Variable),
    ("variable.other.member", Style::Property),
    ("support.variable", Style::Variable),
    ("variable", Style::Variable),
    // A key is a key, even when the format spells it with quotes around it.
    ("meta.mapping.key string", Style::Property),
    ("meta.mapping.key", Style::Property),
    // Structure.
    ("punctuation", Style::Punctuation),
];

/// Turns a token's scope stack into a style slot.
///
/// The same handful of stacks recur on every line of a file, so the answer is
/// memoised: the cost of a line is its tokens, and the cost of a token is
/// usually a hash lookup rather than a walk of the whole table.
pub struct Styler {
    rules: Vec<(ScopeStack, Style)>,
    cache: HashMap<Box<[Scope]>, Style>,
}

/// Distinct scope stacks remembered before the cache is dropped and rebuilt.
/// Far more than a file needs; a bound so a long session cannot grow one.
const CACHE_MAX: usize = 4096;

impl Styler {
    pub fn new() -> Styler {
        let rules = RULES
            .iter()
            .filter_map(|(selector, style)| {
                match selector.parse::<ScopeStack>() {
                    Ok(stack) => Some((stack, *style)),
                    // A typo in the table above, caught by the test below.
                    Err(e) => {
                        eprintln!("scope selector {selector:?}: {e}");
                        None
                    }
                }
            })
            .collect();
        Styler {
            rules,
            cache: HashMap::new(),
        }
    }

    pub fn style(&mut self, stack: &[Scope]) -> Style {
        if stack.is_empty() {
            return Style::Default;
        }
        if let Some(style) = self.cache.get(stack) {
            return *style;
        }
        let mut best = Style::Default;
        let mut best_power = None;
        for (selector, style) in &self.rules {
            if let Some(power) = selector.does_match(stack) {
                if best_power.is_none_or(|previous| power > previous) {
                    best_power = Some(power);
                    best = *style;
                }
            }
        }
        if self.cache.len() >= CACHE_MAX {
            self.cache.clear();
        }
        self.cache.insert(Box::from(stack), best);
        best
    }
}

/// Which scope stacks hold prose, as `language-tool.json` names them.
///
/// The same shape as [`Styler`] and for the same reason: it is asked once per
/// token, the stacks repeat on every line, and the answer is memoised.
///
/// A yes or a no, and nothing else. It used to answer with the selector that
/// matched, so that a report could name the kind of text it was pointed at —
/// but `scopes` is now three clauses wide (`text`, `source comment`,
/// `source string.quoted`) and the term that matched is no answer to "text
/// like this". That question is asked of the stack itself, at the one
/// character the user pointed at, by [`prose_skip_term`].
///
/// The two lists arrive as one selector string each, in the syntax a colour
/// scheme writes them in: `text, source comment, source string.quoted`, with
/// ` - ` to exclude — `text source - comment - string.quoted` is a whole rule
/// in one clause.
pub struct Proser {
    check: Vec<ScopeSelector>,
    /// Beats `check` however specific the match: a fenced code block is inside
    /// the markdown that says the file is prose, and it is not prose.
    skip: Vec<ScopeSelector>,
    cache: HashMap<Box<[Scope]>, bool>,
}

/// One selector string as its terms. Commas and pipes both divide, exactly as
/// they do in `ScopeSelectors`, and a term that will not parse is dropped
/// rather than fatal: it came out of a file the user hand-edited, and the rest
/// of the line still says something useful.
pub fn selectors(list: &str) -> Vec<ScopeSelector> {
    list.split([',', '|'])
        .map(str::trim)
        .filter(|term| !term.is_empty())
        .filter_map(|term| term.parse::<ScopeSelector>().ok())
        .collect()
}

impl Proser {
    pub fn new(check: &str, skip: &str) -> Proser {
        Proser {
            check: selectors(check),
            skip: selectors(skip),
            cache: HashMap::new(),
        }
    }

    /// Nothing to look for: the checker is off, or the scopes list is empty.
    pub fn is_empty(&self) -> bool {
        self.check.is_empty()
    }

    pub fn prose(&mut self, stack: &[Scope]) -> bool {
        if stack.is_empty() {
            return false;
        }
        if let Some(hit) = self.cache.get(stack) {
            return *hit;
        }
        let hit = self.lookup(stack);
        if self.cache.len() >= CACHE_MAX {
            self.cache.clear();
        }
        self.cache.insert(Box::from(stack), hit);
        hit
    }

    fn lookup(&self, stack: &[Scope]) -> bool {
        !self.skip.iter().any(|s| s.does_match(stack).is_some())
            && self.check.iter().any(|s| s.does_match(stack).is_some())
    }
}

/// Which scope stacks hold a colour, as `color_scopes` in `settings.json`
/// names them.
///
/// [`Proser`] with one list rather than two, and for the same reasons: it is
/// asked once per token, the stacks repeat on every line, and the answer is
/// memoised.
///
/// A yes here is a *candidate*, not a colour. The selector says where a value
/// lives — `constant.other.color` is the whole of `#ff8800`, and
/// `meta.function-call.css` is the whole of `rgb(1, 2, 3)`, name and closing
/// bracket included, which is the only way to get at the arguments, since the
/// grammar puts the colour scope on the function's *name*. That same selector
/// matches `url(…)` and `calc(…)`, and those are thrown out by
/// [`crate::syntax::color::parse`], which is the one that knows what a colour
/// is. Aiming a selector too wide costs a failed parse of a short string; it
/// cannot put a wrong swatch on the screen.
pub struct Colorer {
    check: Vec<ScopeSelector>,
    cache: HashMap<Box<[Scope]>, bool>,
}

impl Colorer {
    pub fn new(scopes: &str) -> Colorer {
        Colorer {
            check: selectors(scopes),
            cache: HashMap::new(),
        }
    }

    /// Nothing to look for: no window is showing swatches, or the list is
    /// empty. Then the colourer does not even ask.
    pub fn is_empty(&self) -> bool {
        self.check.is_empty()
    }

    pub fn candidate(&mut self, stack: &[Scope]) -> bool {
        if stack.is_empty() {
            return false;
        }
        if let Some(hit) = self.cache.get(stack) {
            return *hit;
        }
        let hit = self.check.iter().any(|s| s.does_match(stack).is_some());
        if self.cache.len() >= CACHE_MAX {
            self.cache.clear();
        }
        self.cache.insert(Box::from(stack), hit);
        hit
    }
}

/// What "stop checking text like this" is about, out of the scope stack at the
/// word — the term "Disable Scope" adds to `skip_scopes`.
///
/// [`Proser::prose`] answers with the term out of `scopes` that matched, which
/// is the right thing to *name* the prose and much too wide to silence: a typo
/// in a Rust comment matched `comment`, and a button that writes `comment`
/// stops checking every comment of every language forever. The stack at that
/// character says something far more useful — it is what the word actually is —
/// so the term is taken from there:
///
/// - **The innermost scope**, which is the kind of text the word is: a link, an
///   inline code span, a doc comment's directive.
/// - **Never a `meta.` scope.** That prefix means "structure, not appearance"
///   by convention — `meta.paragraph`, `meta.block` — and it describes where
///   the text is, not what it is.
/// - **Never the root**, which is the file's own scope: `text.html.markdown`
///   is the whole file, and silencing it is the "Disable File" button next
///   door.
/// - **Without the language it was written in.** `comment.line.documentation`,
///   not `comment.line.documentation.rust`: the kind of text is the same kind
///   in C, and a file that grows one line per language is a file nobody keeps.
///   The atoms of the root scope are what says which trailing atom that is, so
///   an embedded syntax (`source.js.embedded.html`) trims by either of them.
///
/// `None` when the stack holds nothing narrower than the file itself — plain
/// prose in a markdown paragraph is exactly that — and then the caller falls
/// back to the term that matched, which is all there ever was to say about it.
pub fn prose_skip_term(scopes: &[String]) -> Option<&str> {
    let root = scopes.first()?;
    let language: Vec<&str> = root.split('.').collect();
    let scope = scopes
        .iter()
        .skip(1)
        .rev()
        .find(|scope| !scope.starts_with("meta.") && *scope != root)?;
    match scope.rsplit_once('.') {
        Some((head, last)) if language.contains(&last) => Some(head),
        _ => Some(scope),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two lists are one selector each, in the syntax the rest of the
    /// world writes them in: commas divide and ` - ` excludes.
    #[test]
    fn one_string_says_what_a_list_used_to() {
        let syntaxes = syntaxes();
        let mut proser = Proser::new("comment, text.html.markdown - markup.raw", "");
        let stack = |source: &str, language: Language, at: usize| -> Vec<Scope> {
            let syntax = syntaxes.resolve(None, language, None, source);
            let mut parser = syntect::parsing::ParseState::new(syntax);
            let mut stack = ScopeStack::new();
            let ops = parser.parse_line(source, syntaxes.set()).unwrap();
            let mut here = Vec::new();
            let mut column = 0usize;
            for (offset, op) in ops {
                if offset > at && column <= at {
                    break;
                }
                column = offset;
                stack.apply(&op).unwrap();
                here = stack.as_slice().to_vec();
            }
            here
        };
        let comment = stack("// a sentence\n", Language::Rust, 5);
        assert!(proser.prose(&comment));
        let code = stack("let x = 1;\n", Language::Rust, 5);
        assert!(!proser.prose(&code));
    }

    fn syntaxes() -> Syntaxes {
        Syntaxes {
            set: two_face::syntax::extra_newlines(),
        }
    }

    /// What "Disable Scope" writes: the kind of text the word is, with the
    /// language it happened to be written in taken off, and nothing at all
    /// when the stack holds nothing narrower than the file.
    #[test]
    fn the_scope_to_silence_is_the_kind_of_text_not_the_language() {
        let stack = |scopes: &[&str]| -> Vec<String> {
            scopes.iter().map(|s| s.to_string()).collect()
        };
        // A doc comment in Rust is doc comments everywhere.
        assert_eq!(
            prose_skip_term(&stack(&["source.rust", "comment.line.documentation.rust"])),
            Some("comment.line.documentation")
        );
        // An inline code span in markdown, past the paragraph that holds it.
        assert_eq!(
            prose_skip_term(&stack(&[
                "text.html.markdown",
                "meta.paragraph.markdown",
                "markup.raw.inline.markdown",
            ])),
            Some("markup.raw.inline")
        );
        // An embedded syntax trims by the language of either root.
        assert_eq!(
            prose_skip_term(&stack(&[
                "source.js.embedded.html",
                "comment.line.double-slash.js"
            ])),
            Some("comment.line.double-slash")
        );
        // Plain prose in a markdown paragraph is the file, and the file has a
        // button of its own.
        assert_eq!(
            prose_skip_term(&stack(&["text.html.markdown", "meta.paragraph.markdown"])),
            None
        );
        assert_eq!(prose_skip_term(&stack(&["text.plain"])), None);
        assert_eq!(prose_skip_term(&[]), None);
    }

    /// The names other parts of the editor ask for *by name*, because there is
    /// no file under the text to read one off: git's output, which is a patch
    /// when it comes out of `diff` or `log -p`. A name the set does not have
    /// is a tab that quietly colours as plain text, which is the sort of thing
    /// nobody notices for a year.
    #[test]
    fn the_syntaxes_named_in_code_are_in_the_set() {
        let syntaxes = syntaxes();
        for name in ["Diff", "Git Commit"] {
            assert!(
                syntaxes.set().find_syntax_by_name(name).is_some(),
                "no `{name}` syntax in the set"
            );
        }
    }

    /// Every selector in the table has to parse, or it silently colours
    /// nothing for the life of the binary.
    #[test]
    fn every_selector_parses() {
        for (selector, _) in RULES {
            assert!(
                selector.parse::<ScopeStack>().is_ok(),
                "selector {selector:?} does not parse"
            );
        }
        assert_eq!(Styler::new().rules.len(), RULES.len());
    }

    /// Every language the editor names has to exist in the set — a rename
    /// upstream would otherwise quietly downgrade that language to plain text.
    #[test]
    fn every_language_names_a_syntax_that_exists() {
        let set = two_face::syntax::extra_newlines();
        for language in Language::ALL {
            let Some(name) = language.syntax_name() else {
                continue;
            };
            assert!(
                set.find_syntax_by_name(name).is_some(),
                "{} claims syntax {name:?}, which is not in the set",
                language.name()
            );
        }
    }

    /// The gap that started all this: a TypeScript file is a real TypeScript
    /// file, not a handful of type names on an uncoloured page.
    #[test]
    fn typescript_is_a_first_class_syntax() {
        let syntaxes = syntaxes();
        let syntax = syntaxes.resolve(None, Language::TypeScript, None, "");
        assert_eq!(syntax.name, "TypeScript");
    }

    /// A syntax named outright beats everything the file name suggests — that
    /// is the whole of what the status bar's menu and a pinned extension do.
    /// A name nothing answers to falls through rather than leaving the file
    /// uncoloured: a definition can be taken back out of the user folder.
    #[test]
    fn a_named_syntax_wins_and_an_unknown_one_gets_out_of_the_way() {
        let syntaxes = syntaxes();
        let rs = Some(Path::new("x.rs"));
        assert_eq!(
            syntaxes.resolve(Some("Python"), Language::Rust, rs, "").name,
            "Python"
        );
        assert_eq!(
            syntaxes.resolve(Some("Nothing At All"), Language::Rust, rs, "").name,
            "Rust"
        );
        // The list the menu offers is the set itself, so every name in it
        // resolves to the syntax it names.
        let names = syntaxes.names();
        assert!(names.len() > 100, "{} syntaxes", names.len());
        for name in &names {
            assert_eq!(
                syntaxes.resolve(Some(name), Language::PlainText, None, "").name,
                **name
            );
        }
    }

    /// Resolution walks explicit language, then name, then first line.
    #[test]
    fn resolution_falls_through_to_the_first_line() {
        let syntaxes = syntaxes();
        assert_eq!(
            syntaxes.resolve(None, Language::PlainText, Some(Path::new("x.rs")), "").name,
            "Rust"
        );
        assert_eq!(
            syntaxes
                .resolve(None, Language::PlainText, Some(Path::new("Cargo.lock")), "")
                .name,
            "TOML"
        );
        let shebang = "#!/usr/bin/env python3\n";
        assert_eq!(
            syntaxes.resolve(None, Language::PlainText, Some(Path::new("run")), shebang).name,
            "Python"
        );
        assert_eq!(
            syntaxes.resolve(None, Language::PlainText, None, "").name,
            "Plain Text"
        );
    }

    /// A file with no extension the editor knows still gets coloured, because
    /// the syntax set is far wider than the `Language` menu.
    #[test]
    fn a_language_the_enum_never_heard_of_still_colours() {
        let syntaxes = syntaxes();
        for (file, expected) in [("main.zig", "Zig"), ("flake.nix", "Nix"), ("a.kt", "Kotlin")] {
            let syntax = syntaxes.resolve(None, Language::PlainText, Some(Path::new(file)), "");
            assert_eq!(syntax.name, expected, "{file}");
        }
    }
}

#[cfg(test)]
mod list_tests {
    /// The list the status bar offers is the syntaxes a *file* can be, not the
    /// fragments the definitions include in each other — `Regular Expressions
    /// (Javascript)` is a piece of the JavaScript definition, never a file.
    #[test]
    fn the_syntax_list_leaves_the_fragments_out() {
        let syntaxes = super::Syntaxes {
            set: two_face::syntax::extra_newlines(),
        };
        let names = syntaxes.names();
        assert!(names.iter().any(|n| &**n == "JavaScript"));
        assert!(!names.iter().any(|n| n.starts_with("Regular Expressions")));
        assert!(names.len() < syntaxes.set.syntaxes().len());
    }
}
