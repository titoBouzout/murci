//! The Sublime Text syntax engine: the set of `.sublime-syntax` definitions,
//! how a document is matched to one, and how a token's scope stack is interned
//! so that a colour scheme can be asked about it later.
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

use std::ops::Range;
use std::path::Path;

use syntect::highlighting::ScopeSelector;
use syntect::parsing::{Scope, SyntaxReference, SyntaxSet};
#[cfg(test)]
use syntect::parsing::ScopeStack;

use rustc_hash::FxHashMap;

use super::Language;

/// Sublime Text's own definitions, compiled into the binary by `build.rs`.
/// See that file for where they come from and how a build with no network
/// still produces one.
static UPSTREAM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sublimehq.packdump"));

/// What the build made of them: the commit, the counts, and every definition
/// it had to skip. Small, and the only record of a set quietly getting worse —
/// [`the_upstream_set_is_whole`] reads it.
#[cfg(test)]
pub const REPORT: &str = include_str!(concat!(env!("OUT_DIR"), "/sublimehq.report"));

/// A syntax, and the set it came out of.
///
/// The two always travel together: a `ParseState` is built from a syntax and
/// stepped against a `SyntaxSet`, and a context reference inside it is an
/// index into *that* set. Handing the parser a syntax from one set and the
/// other set to resolve against does not fail loudly — it silently parses with
/// whatever context happens to sit at that index.
#[derive(Clone, Copy)]
pub struct Resolved<'a> {
    pub set: &'a SyntaxSet,
    pub syntax: &'a SyntaxReference,
}

/// Every syntax the editor can colour with, in three tiers.
///
/// **The user's own** beat everything: a definition dropped into
/// `<install>/user/syntaxes/` is somebody saying this is how the language is
/// spelled here.
///
/// **Sublime's**, from <https://github.com/sublimehq/Packages>, are next.
/// They are the definitions the `.sublime-syntax` format is defined by and the
/// ones that move when a language does, and `build.rs` compiles the current
/// ones into the binary.
///
/// **`two-face`'s** are underneath, for the hundred-odd languages Sublime
/// ships nothing for — Zig, Nix, Kotlin, Swift, Terraform, Svelte, SCSS — which
/// are the third-party definitions the `bat` project curates.
///
/// The first two are one set, because the user's may `include` Sublime's and a
/// reference only resolves inside the set it was linked in. `two-face`'s is
/// its own set for the opposite reason: its definitions arrive already linked
/// to each other by index, and anything that reorders or drops one of them
/// leaves the rest pointing at the wrong contexts.
pub struct Syntaxes {
    /// Sublime's, with the user's appended.
    main: SyntaxSet,
    /// Where the user's start in `main`. Equal to the length when there are
    /// none, which is the ordinary install.
    user_from: usize,
    fallback: SyntaxSet,
}

impl Syntaxes {
    /// Built once, on the worker.
    ///
    /// Both dumps are read rather than compiled — a couple of milliseconds
    /// each. *Merging* the user's folder into one costs around four hundred,
    /// whether that folder holds a definition or a hundred: `into_builder`
    /// unlinks every context and `build` links them all again. That is paid
    /// before the first line of the first file can be coloured, which is the
    /// file the user is looking at while the editor starts.
    ///
    /// So the folder is looked at before it is merged, and the usual folder —
    /// the README the install writes into it, and nothing else — keeps the two
    /// dumps as they were read. Somebody who has dropped a definition in still
    /// pays the rebuild: their definition is the one that must win, and
    /// colouring the file with ours first would be showing them a colour we
    /// already know is not theirs.
    pub fn load() -> Syntaxes {
        Syntaxes::load_from(crate::user::dir().as_deref())
    }

    /// The same, told where the user folder is.
    ///
    /// `load` reads that from `user::dir`, which is a process-wide answer. A
    /// test needs its own folder and cannot have one by setting an environment
    /// variable — the variable is the whole process's, and every other test
    /// building a set beside it would read the temporary folder too.
    fn load_from(user: Option<&Path>) -> Syntaxes {
        let compiled = || -> SyntaxSet {
            syntect::dumps::from_uncompressed_data(UPSTREAM).expect("the compiled-in syntax set")
        };
        let main = compiled();
        let user_from = main.syntaxes().len();
        let fallback = two_face::syntax::extra_newlines();
        let Some(dir) = user
            .map(|user| user.join("syntaxes"))
            .filter(|dir| has_definitions(dir))
        else {
            return Syntaxes {
                main,
                user_from,
                fallback,
            };
        };

        // The folder is unchanged since the last time it was merged: read back
        // what that came to, and the four hundred milliseconds are somebody
        // else's, once.
        let cache = user.map(|user| user.join("session/syntaxes.bin"));
        let mark = fingerprint(&dir);
        if let Some(cached) = cache.as_deref().and_then(|at| merged_cache(at, mark)) {
            return Syntaxes {
                main: cached,
                user_from,
                fallback,
            };
        }

        let mut builder = main.into_builder();
        let main = match builder.add_from_folder(&dir, true) {
            Ok(()) => {
                let built = builder.build();
                if let Some(at) = cache.as_deref() {
                    save_merged_cache(at, mark, &built);
                }
                built
            }
            Err(e) => {
                eprintln!("syntaxes in {}: {e}", dir.display());
                // A broken user file must not cost the set it was layered on.
                compiled()
            }
        };
        Syntaxes {
            main,
            user_from,
            fallback,
        }
    }

    /// Every syntax the editor can colour with, by name, in alphabetical
    /// order.
    ///
    /// Sent to the UI thread once when the set is built, because that is the
    /// only thread the sets live on: the status bar's menu has to be able to
    /// list what the colourer can actually do, and three hundred short names
    /// is a list, not a walk of anything. Definitions the user dropped in are
    /// in it like any other, and a name both tiers answer to appears once —
    /// picking it resolves the same way anything else does.
    pub fn names(&self) -> Vec<std::sync::Arc<str>> {
        let mut names: Vec<std::sync::Arc<str>> = self
            .main
            .syntaxes()
            .iter()
            .chain(self.fallback.syntaxes())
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

    /// How many definitions there are across every tier, hidden ones and
    /// duplicates included. What `names()` is measured against, and nothing
    /// else: it is a count of the sets, not of the languages.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.main.syntaxes().len() + self.fallback.syntaxes().len()
    }

    /// Which tier answered, for a test to assert on. Never used to decide
    /// anything: the point of the tiers is that a caller gets an answer and
    /// does not care where it came from.
    #[cfg(test)]
    pub fn tier_of(&self, found: &Resolved<'_>) -> &'static str {
        match std::ptr::eq(found.set, &self.fallback) {
            true => "two-face",
            false => "sublime",
        }
    }

    /// The tiers, most specific first: the user's own, then Sublime's, then
    /// `two-face`'s. Every lookup walks this and takes the first answer, so
    /// there is one place that says which tier wins and it says it once.
    fn tiers(&self) -> [(&SyntaxSet, Range<usize>); 3] {
        let all = self.main.syntaxes().len();
        [
            (&self.main, self.user_from..all),
            (&self.main, 0..self.user_from),
            (&self.fallback, 0..self.fallback.syntaxes().len()),
        ]
    }

    /// The first syntax any tier has that answers `wanted`.
    fn first(&self, wanted: impl Fn(&SyntaxReference) -> bool) -> Option<Resolved<'_>> {
        self.tiers().into_iter().find_map(|(set, range)| {
            set.syntaxes()[range]
                .iter()
                .find(|syntax| wanted(syntax))
                .map(|syntax| Resolved { set, syntax })
        })
    }

    /// Which syntax colours this document.
    ///
    /// A syntax named outright wins over everything: it is somebody saying
    /// "colour this as Perl", either about this one file from the status bar's
    /// menu or about every file with this extension. Nothing else here is a
    /// statement about *these* sets — the `Language` enum knows twenty names
    /// and they know three hundred — so a name that answers to nothing falls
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
    ) -> Resolved<'_> {
        if let Some(found) = chosen.and_then(|want| self.first(|s| s.name == want)) {
            return found;
        }
        let by_name = || {
            language
                .syntax_name()
                .and_then(|want| self.first(|s| s.name == want))
        };
        let deliberate = path.map(Language::from_path) != Some(language);
        if deliberate && language != Language::PlainText {
            if let Some(found) = by_name() {
                return found;
            }
        }
        if let Some(path) = path {
            // The whole file name first, so `Cargo.lock` and `.bashrc` are
            // matched by name rather than by a suffix that means nothing.
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let by_ext = |want: &str| {
                (!want.is_empty())
                    .then(|| self.first(|s| s.file_extensions.iter().any(|e| e == want)))
                    .flatten()
            };
            if let Some(found) = by_ext(name).or_else(|| by_ext(ext)) {
                return found;
            }
        }
        if let Some(found) = by_name() {
            return found;
        }
        // The one lookup that is not tier by tier: matching a first line means
        // running each definition's `first_line_match`, and the compiled
        // regexes for that are cached by `syntect` per *set*, with no way to
        // ask about a range of one. So a set is asked as a whole, and a user
        // definition loses to a Sublime one that also matches the shebang.
        // Rebuilding that cache here to settle it would cost every syntax's
        // regex on the first file opened, to reorder an answer that is already
        // the last guess before plain text.
        for set in [&self.main, &self.fallback] {
            if let Some(syntax) = set.find_syntax_by_first_line(first_line) {
                return Resolved { set, syntax };
            }
        }
        Resolved {
            set: &self.main,
            syntax: self.main.find_syntax_plain_text(),
        }
    }
}

/// What the folder looks like right now, in eight bytes.
///
/// Every definition's path, length and modification time, plus the length of
/// the set they are layered over — so a rebuild of the editor with newer
/// upstream definitions is a different fingerprint too, and the cache from the
/// old binary is not read into the new one. Not a hash of the *contents*:
/// reading every file to find out whether to avoid reading every file is the
/// thing being avoided.
fn fingerprint(dir: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    UPSTREAM.len().hash(&mut hasher);
    let mut files = Vec::new();
    collect_definitions(dir, &mut files, 0);
    files.sort();
    for (path, len, modified) in files {
        path.hash(&mut hasher);
        len.hash(&mut hasher);
        modified.hash(&mut hasher);
    }
    hasher.finish()
}

/// Deep enough for `<Package>/Embeddings/<Name>` and a little slack; a bound
/// rather than an expectation, so a cycle cannot walk forever.
const MAX_DEPTH: usize = 8;

fn collect_definitions(
    dir: &std::path::Path,
    out: &mut Vec<(String, u64, u64)>,
    depth: usize,
) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
            collect_definitions(&path, out, depth + 1);
            continue;
        }
        if path.extension().is_none_or(|e| e != "sublime-syntax") {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let modified = meta
            .modified()
            .ok()
            .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|since| since.as_nanos() as u64)
            .unwrap_or(0);
        out.push((path.to_string_lossy().into_owned(), meta.len(), modified));
    }
}

/// The merged set from last time, if it is still the answer.
///
/// Anything at all wrong with the file — missing, truncated, written by a
/// build whose dump format has since changed — is not an error: it is a slow
/// start and a fresh cache. There is nothing here that cannot be worked out
/// again.
fn merged_cache(at: &std::path::Path, mark: u64) -> Option<SyntaxSet> {
    let bytes = std::fs::read(at).ok()?;
    let (head, dump) = bytes.split_at_checked(8)?;
    if u64::from_le_bytes(head.try_into().ok()?) != mark {
        return None;
    }
    syntect::dumps::from_uncompressed_data(dump).ok()
}

/// Kept in `session/`, with the other two files the editor writes for itself —
/// the places cache and the undo stacks — because that is what it is: not a
/// preference and not something to hand-edit, just an answer worked out once
/// and worth not working out again. Deleting it costs one slow start.
fn save_merged_cache(path: &std::path::Path, mark: u64, set: &SyntaxSet) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut bytes = mark.to_le_bytes().to_vec();
    if syntect::dumps::dump_uncompressed_to_writer(set, &mut bytes).is_ok() {
        let _ = std::fs::write(path, bytes);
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

/// The distinct scope stacks a window of lines turned out to hold, and the
/// index each one goes by.
///
/// This is the whole of what the colourer decides about *appearance*: nothing
/// here knows that a keyword is purple, or that there is such a thing as a
/// keyword. A token is its scope stack — `source.rust keyword.control` — which
/// is the vocabulary the syntax definitions write and the vocabulary a colour
/// scheme reads. What colour that comes to is the scheme's answer, worked out
/// per window, where a scheme can be swapped without re-reading a line of text.
///
/// It used to be a table of selectors in this file mapping some fifty scopes
/// onto twenty-odd named slots. Everything outside the table was one colour —
/// which is why a diff was a grey page: nothing in it said `keyword`, and
/// `markup.inserted` was not a slot anybody had thought to add. A scheme
/// carries seventy-odd rules of its own and already knows what an inserted
/// line is.
///
/// The same handful of stacks recur on every line, so this is a hash lookup
/// per token and a push for the few that are new — the same cost the table's
/// memo used to pay, minus the table. `FxHashMap` rather than the standard
/// one: the key is a slice of `u64`s and this is asked once per token, where
/// SipHash costs more than the lookup it protects and protects against
/// nothing — the keys are scope stacks a syntax definition produced, not
/// input a stranger chose.
#[derive(Default)]
pub struct Scopes {
    stacks: Vec<Box<[Scope]>>,
    index: FxHashMap<Box<[Scope]>, u32>,
}

/// Distinct scope stacks remembered before the cache is dropped and rebuilt.
/// Far more than a file needs; a bound so a long session cannot grow one.
const CACHE_MAX: usize = 4096;

impl Scopes {
    /// The index this stack goes by, minting one if it is new.
    pub fn intern(&mut self, stack: &[Scope]) -> u32 {
        if let Some(id) = self.index.get(stack) {
            return *id;
        }
        let id = self.stacks.len() as u32;
        self.stacks.push(Box::from(stack));
        self.index.insert(Box::from(stack), id);
        id
    }

    /// The table the spans index, in index order. Handed to the map that was
    /// built with it, and never used again.
    pub fn into_table(self) -> Vec<Box<[Scope]>> {
        self.stacks
    }
}

/// Which scope stacks hold prose, as `language-tool.json` names them.
///
/// The same shape as [`Scopes`] and for the same reason: it is asked once per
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
    cache: FxHashMap<Box<[Scope]>, bool>,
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
            cache: FxHashMap::default(),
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
    cache: FxHashMap<Box<[Scope]>, bool>,
}

impl Colorer {
    pub fn new(scopes: &str) -> Colorer {
        Colorer {
            check: selectors(scopes),
            cache: FxHashMap::default(),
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
            let found = syntaxes.resolve(None, language, None, source);
            let mut parser = syntect::parsing::ParseState::new(found.syntax);
            let mut stack = ScopeStack::new();
            let ops = parser.parse_line(source, found.set).unwrap();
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
        Syntaxes::load()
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
                syntaxes.names().iter().any(|n| &**n == name),
                "no `{name}` syntax in the set"
            );
        }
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
        assert_eq!(syntax.syntax.name, "TypeScript");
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
            syntaxes.resolve(Some("Python"), Language::Rust, rs, "").syntax.name,
            "Python"
        );
        assert_eq!(
            syntaxes.resolve(Some("Nothing At All"), Language::Rust, rs, "").syntax.name,
            "Rust"
        );
        // The list the menu offers is the set itself, so every name in it
        // resolves to the syntax it names.
        let names = syntaxes.names();
        assert!(names.len() > 100, "{} syntaxes", names.len());
        for name in &names {
            assert_eq!(
                syntaxes.resolve(Some(name), Language::PlainText, None, "").syntax.name,
                **name
            );
        }
    }

    /// Resolution walks explicit language, then name, then first line.
    #[test]
    fn resolution_falls_through_to_the_first_line() {
        let syntaxes = syntaxes();
        assert_eq!(
            syntaxes.resolve(None, Language::PlainText, Some(Path::new("x.rs")), "").syntax.name,
            "Rust"
        );
        assert_eq!(
            syntaxes
                .resolve(None, Language::PlainText, Some(Path::new("Cargo.lock")), "")
                .syntax
                .name,
            "TOML"
        );
        let shebang = "#!/usr/bin/env python3\n";
        assert_eq!(
            syntaxes.resolve(None, Language::PlainText, Some(Path::new("run")), shebang).syntax.name,
            "Python"
        );
        assert_eq!(
            syntaxes.resolve(None, Language::PlainText, None, "").syntax.name,
            "Plain Text"
        );
    }

    /// `vendor/syntect` is still the patched copy.
    ///
    /// Every one of the four changes is invisible when it is lost: the build
    /// succeeds, the set loads, and files simply come out coloured worse. So
    /// each is looked for by name, in the file it lives in, and re-vendoring
    /// without one of them fails here rather than a year from now.
    ///
    /// `vendor/PATCH.md` says what each change is and how to put it back.
    #[test]
    fn the_vendored_parser_is_still_patched() {
        for (what, file, marker) in [
            (
                "branch/fail",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "MatchOperation::Branch",
            ),
            (
                "branch/fail",
                include_str!("../../vendor/syntect/src/parsing/syntax_definition.rs"),
                "Fail(String)",
            ),
            (
                "the literal prefilter",
                include_str!("../../vendor/syntect/src/parsing/regex.rs"),
                "enum Prefilter",
            ),
            (
                "the region cloned once per token",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "struct BestMatch",
            ),
            (
                "the uncompressed dump writer",
                include_str!("../../vendor/syntect/src/dumps.rs"),
                "dump_uncompressed_to_writer",
            ),
        ] {
            assert!(
                file.contains(marker),
                "vendor/syntect has been re-vendored without {what} — see \
                 vendor/PATCH.md and workflow rule 5"
            );
        }

        // And that the prefilter is still checked rather than trusted: the
        // assertion is the whole reason it is allowed to skip a search.
        let regex = include_str!("../../vendor/syntect/src/parsing/regex.rs");
        assert!(
            regex.contains("debug_assert!(")
                && regex.contains("prefilter rejected a line the engine matches"),
            "the prefilter no longer checks itself against the engine it skips"
        );
    }

    /// A folder of the user's own is merged once and read back after that.
    ///
    /// The merge is the expensive thing in this file — `into_builder` unlinks
    /// every context and `build` links three hundred syntaxes again — and it
    /// happens before the first line of the first file can be coloured. So it
    /// is done once per state of that folder, and a start that finds the
    /// folder as it left it reads a dump instead.
    #[test]
    fn a_merged_folder_is_only_merged_once() {
        let root = std::env::temp_dir().join("text-editor-syntax-cache");
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        let definition = |body: &str| {
            std::fs::write(
                root.join("syntaxes/Mine.sublime-syntax"),
                format!(
                    "%YAML 1.2\n---\nname: Mine Alone\nscope: source.mine\n\
                     file_extensions: [mine]\ncontexts:\n  main:\n    - match: {body}\n\
                           scope: keyword.mine\n"
                ),
            )
            .unwrap();
        };
        definition("hello");

        let cache = root.join("session/syntaxes.bin");
        assert!(!cache.exists(), "nothing has been merged yet");

        let cold = Syntaxes::load_from(Some(&root));
        let found = cold.resolve(None, Language::PlainText, Some(Path::new("a.mine")), "");
        assert_eq!(found.syntax.name, "Mine Alone");
        assert!(cache.exists(), "the merge was not written down");
        let written = std::fs::metadata(&cache).unwrap().len();

        // Same folder, so the same answer, out of the file this time.
        let warm = Syntaxes::load_from(Some(&root));
        let found = warm.resolve(None, Language::PlainText, Some(Path::new("a.mine")), "");
        assert_eq!(found.syntax.name, "Mine Alone");
        assert_eq!(std::fs::metadata(&cache).unwrap().len(), written);
        // And Sublime's definitions are still underneath it.
        let rust = warm.resolve(None, Language::PlainText, Some(Path::new("a.rs")), "");
        assert_eq!(rust.syntax.name, "Rust");

        // A folder that changed is a folder merged again: the cache names the
        // state it was built from, and this is not that state.
        definition("hello there");
        assert!(
            merged_cache(&cache, fingerprint(&root.join("syntaxes"))).is_none(),
            "an edited folder was taken for the one that was cached"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The languages Sublime maintains itself are coloured by Sublime's own
    /// definitions, which is the whole point of fetching them: a definition
    /// that lost to `two-face`'s older copy would be a tier that does nothing.
    #[test]
    fn sublime_answers_for_the_languages_it_ships() {
        let syntaxes = syntaxes();
        for (file, expected) in [
            ("a.rs", "Rust"),
            ("a.html", "HTML"),
            ("a.css", "CSS"),
            ("a.js", "JavaScript"),
            ("a.ts", "TypeScript"),
            ("a.py", "Python"),
            ("a.md", "Markdown"),
            ("a.go", "Go"),
            ("a.php", "PHP"),
            ("a.c", "C"),
            ("a.json", "JSON"),
            ("a.yaml", "YAML"),
        ] {
            let found = syntaxes.resolve(None, Language::PlainText, Some(Path::new(file)), "");
            assert_eq!(found.syntax.name, expected, "{file}");
            assert_eq!(syntaxes.tier_of(&found), "sublime", "{file}");
        }
    }

    /// And the ones it does not ship come from underneath, which is the other
    /// half: dropping `two-face` for being older would drop a hundred
    /// languages Sublime has never had a definition for.
    #[test]
    fn two_face_answers_for_what_sublime_does_not() {
        let syntaxes = syntaxes();
        for (file, expected) in [
            ("a.zig", "Zig"),
            ("a.nix", "Nix"),
            ("a.kt", "Kotlin"),
            ("a.swift", "Swift"),
            ("a.tf", "Terraform"),
            ("a.scss", "SCSS"),
        ] {
            let found = syntaxes.resolve(None, Language::PlainText, Some(Path::new(file)), "");
            assert_eq!(found.syntax.name, expected, "{file}");
            assert_eq!(syntaxes.tier_of(&found), "two-face", "{file}");
        }
    }

    /// The set the build compiled in is a set, not a handful of leftovers.
    ///
    /// A floor rather than a number: upstream adds and removes definitions and
    /// this must not fail for that. What it catches is the build quietly
    /// producing nothing — no network and no cache, a rewrite that started
    /// throwing away every file — which otherwise shows up as a language
    /// nobody noticed had gone back to `two-face`'s copy.
    #[test]
    fn the_build_kept_what_it_fetched() {
        // The report reads "197 definitions, 1 skipped, ...", so a count is
        // the word before its label.
        let words: Vec<&str> = REPORT.split_whitespace().collect();
        let count = |label: &str| -> usize {
            words
                .iter()
                .position(|word| word.starts_with(label))
                .and_then(|at| at.checked_sub(1))
                .and_then(|at| words[at].parse().ok())
                .unwrap_or(0)
        };
        assert!(
            count("definitions") > 150,
            "the upstream set is nearly empty:\n{REPORT}"
        );
        assert!(
            count("skipped") < 10,
            "too many definitions were skipped:\n{REPORT}"
        );
    }

    /// A file with no extension the editor knows still gets coloured, because
    /// the syntax set is far wider than the `Language` menu.
    #[test]
    fn a_language_the_enum_never_heard_of_still_colours() {
        let syntaxes = syntaxes();
        for (file, expected) in [("main.zig", "Zig"), ("flake.nix", "Nix"), ("a.kt", "Kotlin")] {
            let syntax = syntaxes.resolve(None, Language::PlainText, Some(Path::new(file)), "");
            assert_eq!(syntax.syntax.name, expected, "{file}");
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
        let syntaxes = super::Syntaxes::load();
        let names = syntaxes.names();
        assert!(names.iter().any(|n| &**n == "JavaScript"));
        assert!(!names.iter().any(|n| n.starts_with("Regular Expressions")));
        assert!(names.len() < syntaxes.count());
    }
}






