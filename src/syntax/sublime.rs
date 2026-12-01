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

/// The whole syntax set, compiled into the binary by `build.rs`: Sublime's own
/// definitions and, underneath them, the third-party ones `bat` curates for the
/// languages Sublime ships none for. See that file for where they come from,
/// why they are one set, and how a build with no network still produces one.
static COMPILED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sublimehq.packdump"));

/// The `.tmPreferences` beside those definitions, as a second dump: what every
/// one of those languages calls a comment and how it indents.
///
/// Separate because a `SyntaxSet` does not carry its metadata through
/// serialization — the field is `#[serde(skip)]` upstream, and writing it
/// alongside is upstream's own advice. Thirty kilobytes, read at the same
/// moment the set is and put straight back onto it, so nothing downstream has
/// to know there were two files.
static COMPILED_METADATA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sublimehq.metadump"));

// `SYNTECT_UPTO`: where `syntect`'s own end — Plain Text, which is built in
// code rather than read from a definition anybody wrote.
//
// `SUBLIME_FROM`: where Sublime's own definitions start in the set. Everything
// between the two is the third-party set's, everything after it is the user's.
// Written by `build.rs`, which is the only thing that knows the order it added
// them in.
include!(concat!(env!("OUT_DIR"), "/boundary.rs"));

/// What the build made of them: the commit, the counts, and every definition
/// it had to skip. Small, and the only record of a set quietly getting worse —
/// [`the_build_kept_what_it_fetched`] reads it.
#[cfg(test)]
pub const REPORT: &str = include_str!(concat!(env!("OUT_DIR"), "/sublimehq.report"));

/// A number out of the build report's `counts:` line.
///
/// The line exists so that this is a lookup by name — the report's prose
/// can be reworded, and the numbers are still where they were. Reading
/// them out of the sentence, which is what this used to do, meant the test
/// broke on a comma.
#[cfg(test)]
pub fn counted(what: &str) -> usize {
    REPORT
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("counts:"))
        .and_then(|counts| {
            counts
                .split_whitespace()
                .find_map(|pair| pair.strip_prefix(&format!("{what}=")))
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or_else(|| panic!("no {what} in the build report:\n{REPORT}"))
}

/// Whether this build has any of Sublime's definitions at all — and if it
/// has none, says so on the way past.
///
/// A machine with no network and no cache builds a working editor out of
/// whatever is cached, down to Plain Text alone: that is what the fallback is
/// for, and it is the right answer there. What was not right is that seven tests about
/// Sublime's definitions then failed, with messages that never mentioned the
/// network — a fresh clone behind a firewall, or CI with a wiped cache, got a
/// red `cargo test`, and the messages talked about a missing
/// `keyword.declaration` or a set of 221 definitions. Neither says "you have
/// none of the definitions these are about".
///
/// So those seven ask this first. It is not a weaker test: on a machine where
/// there is something to assert they assert exactly what they did, and on one
/// where there is not they say the reason out loud. The tests that hold either
/// way — a language the third-party set supplies, the tier order among what is there,
/// the merged user folder — do not ask, and still run.
#[cfg(test)]
pub fn without_sublimes_definitions(test: &str) -> bool {
    if counted("definitions") > 0 {
        return false;
    }
    eprintln!(
        "{test}: nothing to test — this build fetched none of Sublime's \
         definitions and the set is the third-party one alone. The editor is fine \
         like this; run `make syntaxes` on a machine with a network to get \
         the rest. The build said:\n{REPORT}"
    );
    true
}

/// A syntax, and the set it came out of.
///
/// There is only one set now, so this is a convenience rather than a
/// necessity — but it is the one that keeps a `ParseState` and the set it is
/// stepped against travelling together, which is a pairing that fails silently
/// when it is broken: a context reference is an index, and the wrong set
/// answers with whatever happens to sit at it.
#[derive(Clone, Copy)]
pub struct Resolved<'a> {
    pub set: &'a SyntaxSet,
    pub syntax: &'a SyntaxReference,
}

/// Every syntax the editor can colour with: one set, built at compile time,
/// read in one go.
///
/// The order inside it is load-bearing and is decided by `build.rs`:
/// the third-party definitions first, Sublime's on top of them, and the user's —
/// if they keep any — appended last. That is the order `syntect` resolves a
/// `scope:` reference in, since `find_id` takes the last syntax that answers;
/// so Sublime's HTML embedding `scope:source.js` reaches Sublime's JavaScript,
/// and a definition of the user's stands in for whichever of ours it names.
///
/// Looking a syntax up *by name or extension* is the other way round — the
/// user's first, then Sublime's, then the rest — and that is this file's job
/// rather than `syntect`'s, which is what [`Syntaxes::tiers`] is.
/// Where a definition came from, which is the one thing a name on its own does
/// not say.
///
/// Four answers, and they are four different projects with four different ideas
/// of how current a language is: Sublime's own, fetched at build time; the
/// third-party ones `bat` curates for the languages Sublime ships none for,
/// fetched from the repositories it pins; `syntect`'s own; and a file the user
/// dropped in. Two of them can carry a definition for the same language, and
/// which one is colouring a file is exactly the question somebody opening this
/// menu is asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// A file of the user's own, from `<install>/user/syntaxes/`.
    User,
    /// <https://github.com/sublimehq/Packages>, fetched by `build.rs`.
    Sublime,
    /// The third-party definitions `bat` curates, from their own repositories.
    Bat,
    /// Built into `syntect`: Plain Text, and nothing else.
    Syntect,
}

impl Source {
    /// What the menu writes in front of the name, separator and all — so that
    /// a row is drawn from a `&'static str` and a name, with nothing built per
    /// frame. Short on purpose: it is repeated down three hundred rows, and the
    /// name is the thing being read.
    pub fn prefix(self) -> &'static str {
        match self {
            Source::User => "user: ",
            Source::Sublime => "ST: ",
            Source::Bat => "bat: ",
            Source::Syntect => "syntect: ",
        }
    }
}

/// A syntax the editor can colour with, and where it came from.
#[derive(Clone, Debug)]
pub struct SyntaxName {
    pub name: std::sync::Arc<str>,
    pub source: Source,
    /// `<source>: <name>`, built once here rather than once a frame per row:
    /// this is what the filter matches against, and a query is scored against
    /// every row in the set. The menu *draws* the two halves separately, in two
    /// colours, out of `source.prefix()` and `name`.
    pub caption: std::sync::Arc<str>,
}

impl SyntaxName {
    pub fn new(name: &str, source: Source) -> SyntaxName {
        SyntaxName {
            name: std::sync::Arc::from(name),
            source,
            caption: std::sync::Arc::from(format!("{}{name}", source.prefix()).as_str()),
        }
    }
}

pub struct Syntaxes {
    set: SyntaxSet,
    /// Where the user's own definitions start. Equal to the length when there
    /// are none, which is the ordinary install.
    user_from: usize,
}

impl Syntaxes {
    /// Built once, on the worker.
    ///
    /// One dump, read rather than compiled — around ten milliseconds for the
    /// three hundred and eighty-odd definitions in it, on the highlight worker
    /// and before the first file is coloured. There is nothing else: they were
    /// read from YAML, linked, merged and dumped when the editor was built,
    /// which is the whole of why starting it is not slow. `make bench` prints
    /// this number.
    ///
    /// *Merging* a folder of the user's own into it costs around four hundred
    /// milliseconds, whether that folder holds a definition or a hundred:
    /// `into_builder` unlinks every context and `build` links three hundred
    /// syntaxes again. So it is done once per state of that folder and written
    /// down — see [`merged_cache`] — and the usual folder, the README the
    /// install writes into it and nothing else, never pays it at all.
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
            let mut set: SyntaxSet = syntect::dumps::from_uncompressed_data(COMPILED)
                .expect("the compiled-in syntax set");
            set.set_metadata(
                syntect::dumps::from_uncompressed_data(COMPILED_METADATA)
                    .expect("the compiled-in syntax metadata"),
            );
            set
        };
        let set = compiled();
        let user_from = set.syntaxes().len();
        let Some(dir) = user
            .map(|user| user.join("syntaxes"))
            .filter(|dir| has_definitions(dir))
        else {
            return Syntaxes { set, user_from };
        };

        // The folder is unchanged since the last time it was merged: read back
        // what that came to, and the four hundred milliseconds are somebody
        // else's, once.
        let cache = user.map(|user| user.join("session/syntaxes.bin"));
        let mark = fingerprint(&dir);
        if let Some(cached) = cache.as_deref().and_then(|at| merged_cache(at, mark)) {
            return Syntaxes {
                set: cached,
                user_from,
            };
        }

        let mut builder = set.into_builder();
        // A definition of the user's that will not load costs them that file
        // and nothing else: `add_from_folder` skips it, says so, and carries
        // on with the rest of the folder. So the folder is only a failure when
        // walking it is, and what it could not read is worth saying out loud —
        // it came out of a file they hand-wrote, and silence would look like
        // the file being ignored on purpose.

        // A `.tmPreferences` of the user's with a `<![CDATA[…]]>` section in
        // it reads back as *nothing* — the plist reader downstream skips those
        // events — so a comment token holding a `<` would silently answer for
        // no language at all. The build stages its own copies through
        // [`crate::syntax::cdata::uncdata`] for exactly this; the user's
        // folder is not ours to rewrite (the eleventh rule), so it is mirrored
        // into a staging folder first and read from there instead. Only when
        // there is a section to unwrap: the ordinary folder has none and is
        // read where it lies.
        let staged = staged_without_cdata(&dir);
        let read_from = staged.as_deref().unwrap_or(dir.as_path());
        let set = match builder.add_from_folder(read_from, true) {
            Ok(()) => {
                for warning in builder.warnings() {
                    eprintln!("syntaxes in {}: {warning}", dir.display());
                }
                let built = builder.build();
                if let Some(at) = cache.as_deref() {
                    save_merged_cache(at, mark, &built);
                }
                built
            }
            Err(e) => {
                eprintln!("syntaxes in {}: {e}", dir.display());
                // A folder that cannot be walked must not cost the set it was
                // layered on.
                compiled()
            }
        };
        if let Some(at) = staged.as_deref() {
            let _ = crate::workers::delete::dir_all(at);
        }
        Syntaxes { set, user_from }
    }

    /// Every syntax the editor can colour with, by name and by where it came
    /// from, in alphabetical order.
    ///
    /// Sent to the UI thread once when the set is built, because that is the
    /// only thread the set lives on: the status bar's menu has to be able to
    /// list what the colourer can actually do, and three hundred short names
    /// is a list, not a walk of anything. Definitions the user dropped in are
    /// in it like any other.
    ///
    /// One row per *name*, and where two sources answer to the same one the row
    /// is the source that would actually win the lookup — [`Syntaxes::tiers`]
    /// says which, and a menu offering `bat: JavaScript` that then colours
    /// the file with Sublime's would be the row lying about itself.
    pub fn names(&self) -> Vec<SyntaxName> {
        let mut names: Vec<(usize, SyntaxName)> = self
            .set
            .syntaxes()
            .iter()
            .enumerate()
            // Not the ones a definition marks `hidden`. Those are the pieces
            // other definitions `include` — the regular expression inside a
            // JavaScript file, the string inside a shell script — and they are
            // hidden precisely because nobody ever means to colour a *file*
            // with one. Sublime's own syntax menu leaves them out for the same
            // reason. Nothing else is filtered: a definition that says it can
            // colour a file is offered, however obscure the file.
            .filter(|(_, s)| !s.hidden)
            .map(|(at, s)| (at, SyntaxName::new(&s.name, self.source_at(at))))
            .collect();
        // By name, and within a name by whichever of them a lookup would
        // find — the tier first, and inside a tier the lower index, which is
        // what `first` takes. So the row `dedup_by` keeps is the row that
        // answers. `Plain Text` is the case that makes this more than
        // pedantry: `syntect`'s own and the third-party one's are in the same tier, and
        // the one that wins is the one that was added first.
        names.sort_unstable_by(|(a_at, a), (b_at, b)| {
            (a.name.to_lowercase(), self.tier_rank(*a_at), *a_at).cmp(&(
                b.name.to_lowercase(),
                self.tier_rank(*b_at),
                *b_at,
            ))
        });
        names.dedup_by(|(_, a), (_, b)| a.name == b.name);
        names.into_iter().map(|(_, name)| name).collect()
    }

    /// Which tier an index is in, most specific first. The tiers are
    /// [`Syntaxes::tiers`]; this is the same answer as a number to sort by.
    fn tier_rank(&self, at: usize) -> usize {
        self.tiers()
            .iter()
            .position(|tier| tier.contains(&at))
            .unwrap_or(usize::MAX)
    }

    /// Which of the four this index came out of. The order is `build.rs`'s and
    /// is written down by it; see the constants at the top of this file.
    fn source_at(&self, at: usize) -> Source {
        match at {
            _ if at >= self.user_from => Source::User,
            _ if at >= SUBLIME_FROM => Source::Sublime,
            _ if at >= SYNTECT_UPTO => Source::Bat,
            _ => Source::Syntect,
        }
    }

    /// How many definitions there are, hidden ones included. What `names()` is
    /// measured against, and nothing else.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        self.set.syntaxes().len()
    }

    #[cfg(test)]
    pub fn set(&self) -> &SyntaxSet {
        &self.set
    }

    /// What this syntax calls a comment, and how it indents.
    ///
    /// The answer to a scope, not to a name: a `.tmPreferences` is filed under
    /// a scope *selector*, so `source.c++` reaches the entry written for
    /// `source.c++, source.c` and a dialect reaches its parent's. Asked with
    /// the syntax's own scope and nothing under it — a document is one language
    /// as far as an edit is concerned, and the caret's full stack is a question
    /// only the parser can answer, asynchronously, which is no use to a
    /// keystroke that has to insert text now.
    ///
    /// So JavaScript inside a `<script>` block comments the way HTML does. That
    /// is the known cost of the answer being exact and immediate rather than
    /// right and a frame late, and it is written here rather than discovered.
    ///
    /// Resolved once per document per syntax on the worker and sent over with
    /// the colours — see [`crate::syntax::SyntaxRules`] — because the metadata lives
    /// with the set, and the set lives here.
    pub fn rules_for(&self, syntax: &SyntaxReference) -> crate::syntax::SyntaxRules {
        use syntect::parsing::MetadataItems;

        let scoped = self.set.metadata().metadata_for_scope(&[syntax.scope]);
        // A `.tmPreferences` whose scope selector is empty matches every
        // language and answers for none of them — `build.rs` drops the one
        // Sublime ships, and this is the same guard for a file of the user's.
        // An empty token is the same thing said one level down: a comment that
        // is the empty string is not a comment, and inserting it would leave
        // the line looking untouched and the file unparseable if it were not.
        let usable = |text: &String| match text.trim().is_empty() {
            true => None,
            false => Some(text.clone()),
        };
        // The same rule `ScopedMetadata`'s own accessors follow, per field: the
        // matches are in order of how specifically they matched, and a field is
        // whatever the first entry that has one says. An entry written for
        // `source.c` can carry the comment token while the one written for
        // `source.c++` carries only the indent patterns.
        //
        // Nothing filters the entries beyond that, and it is worth saying why,
        // because this did for a while: a `.tmPreferences` scoped
        // `(source.c | source.c++) & comment.block` — C++'s
        // `Indentation Rules - Comments`, whose whole content is
        // `unIndentedLinePattern: .` — used to answer here, because
        // `ScopeSelectors` had no conjunction and one of the selectors it split
        // that into was a bare `source.c++`. Every line of every C++ file came
        // out excluded from the indentation. `metadata_for_scope` is asked with
        // the file's scope alone, and now that `&` means what Sublime says it
        // means, an entry about a comment does not answer for the file.
        let first = |what: &dyn Fn(&MetadataItems) -> Option<String>| -> Option<String> {
            scoped
                .items
                .iter()
                .filter(|(_, set)| !set.selector_string.trim().is_empty())
                .find_map(|(_, set)| what(&set.items))
        };
        // Which of `TM_COMMENT_START`, `_2` and `_3` the *line* comment came out
        // of, so that the `TM_COMMENT_DISABLE_INDENT` beside that one can be
        // found rather than whichever happens to have no suffix.
        //
        // The same walk `syntect`'s own `get_line_comment_marker` makes — the
        // first `START` with no `END` beside it — because the answer has to be
        // about the marker it actually gave us. Reading the unsuffixed key
        // instead would answer with C's `_2`, which is about its `/* */`. It is
        // private there, so this mirrors it, and
        // `a_comment_marker_can_belong_at_the_margin` is what notices if the two
        // ever stop agreeing.
        let at_margin = || -> bool {
            scoped
                .items
                .iter()
                .filter(|(_, set)| !set.selector_string.trim().is_empty())
                .find_map(|(_, set)| {
                    let vars = &set.items.shell_variables;
                    let suffix = ["", "_2", "_3"].into_iter().find(|suffix| {
                        vars.contains_key(&format!("TM_COMMENT_START{suffix}"))
                            && !vars.contains_key(&format!("TM_COMMENT_END{suffix}"))
                    })?;
                    Some(
                        vars.get(&format!("TM_COMMENT_DISABLE_INDENT{suffix}"))
                            .is_some_and(|value| value == "yes"),
                    )
                })
                .unwrap_or(false)
        };

        // The same walk as `first`, for the keys that are flags rather than
        // patterns: an entry that does not mention one does not answer for it,
        // so the first entry that does is the answer and `None` means nobody
        // said.
        let flag = |what: &dyn Fn(&MetadataItems) -> Option<bool>| -> Option<bool> {
            scoped
                .items
                .iter()
                .filter(|(_, set)| !set.selector_string.trim().is_empty())
                .find_map(|(_, set)| what(&set.items))
        };
        // **What Sublime's own fallback says, which we cannot ship.** ST's
        // `Default` package carries a `.tmPreferences` scoped to bare `source`
        // — `indentParens: true`, a brace `increaseIndentPattern`, and a
        // `preserveIndent: true` scoped to `comment` — and that package is not
        // in `sublimehq/Packages`, so it is not in `.syntaxes/` and no fetch
        // will ever bring it. The flag half of it is here, at the one place
        // that decides what a language that never mentions the key does.
        //
        // Measured before it was written: `tools/sublime-oracle/`'s
        // `indentation` probe pressed Return in ST at the end of `foo(a,` and
        // `x = [1,` in nine languages, and Rust — whose whole file is two brace
        // patterns — indents after the first and not the second, while plain
        // text, which has no `.tmPreferences` at all, indents after neither.
        //
        // Only the flags. The brace pattern that comes with them would give an
        // `increaseIndentPattern` to every `source.*` language that ships none
        // — Clojure, TOML, Lisp, R — which is what ST does and is a change to
        // three hundred languages rather than to the two keys this is about.
        let under_source = syntect::parsing::Scope::new("source")
            .is_ok_and(|source| source.is_prefix_of(syntax.scope));
        // And the other half of Sublime's own division: `text.` is prose.
        // Asked rather than taken as "not source", so a definition whose scope
        // is neither — an embedding, something hand-written — is not read as
        // prose because of what it is not.
        let under_text = syntect::parsing::Scope::new("text")
            .is_ok_and(|text| text.is_prefix_of(syntax.scope));

        crate::syntax::SyntaxRules {
            line_comment: first(&|items| items.line_comment.as_ref().and_then(usable)),
            line_comment_at_margin: at_margin(),
            block_comment: scoped
                .items
                .iter()
                .filter(|(_, set)| !set.selector_string.trim().is_empty())
                .find_map(|(_, set)| match set.items.block_comment.as_ref() {
                    Some((open, close)) => Some((usable(open)?, usable(close)?)),
                    None => None,
                }),
            increase_indent: first(&|items| {
                items
                    .increase_indent_pattern
                    .as_ref()
                    .and_then(|r| usable(&r.regex_str().to_string()))
            }),
            decrease_indent: first(&|items| {
                items
                    .decrease_indent_pattern
                    .as_ref()
                    .and_then(|r| usable(&r.regex_str().to_string()))
            }),
            bracket_indent: first(&|items| {
                items
                    .bracket_indent_next_line_pattern
                    .as_ref()
                    .and_then(|r| usable(&r.regex_str().to_string()))
            }),
            disable_indent_next_line: first(&|items| {
                items
                    .disable_indent_next_line_pattern
                    .as_ref()
                    .and_then(|r| usable(&r.regex_str().to_string()))
            }),
            unindented_line: first(&|items| {
                items
                    .unindented_line_pattern
                    .as_ref()
                    .and_then(|r| usable(&r.regex_str().to_string()))
            }),
            text_scope: under_text,
            indent_parens: flag(&|items| items.indent_parens).unwrap_or(under_source),
            indent_square_brackets: flag(&|items| items.indent_square_brackets).unwrap_or(false),
            preserve_indent: flag(&|items| items.preserve_indent).unwrap_or(false),
            indent_on_paste: first(&|items| items.indent_on_paste.as_ref().and_then(usable)),
        }
    }

    /// The tiers, most specific first: the user's own, then Sublime's, then
    /// the third-party ones underneath. Every lookup by name or extension
    /// walks this and takes the first answer, so there is one place that says
    /// which wins and it says it once.
    fn tiers(&self) -> [Range<usize>; 3] {
        let all = self.set.syntaxes().len();
        [
            self.user_from..all,
            SUBLIME_FROM.min(self.user_from)..self.user_from,
            0..SUBLIME_FROM.min(self.user_from),
        ]
    }

    /// The first syntax any tier has that answers `wanted`.
    fn first(&self, wanted: impl Fn(&SyntaxReference) -> bool) -> Option<Resolved<'_>> {
        let all = self.set.syntaxes();
        self.tiers().into_iter().find_map(|range| {
            all[range.clone()]
                .iter()
                .find(|syntax| wanted(syntax))
                .map(|syntax| Resolved {
                    set: &self.set,
                    syntax,
                })
        })
    }

    /// Where in the set the answer came from.
    ///
    /// What the highlight worker files a document's colouring under, so that
    /// [`Syntaxes::forget_all_but`] knows which definitions are still being
    /// read through; and what a test asserts a tier with.
    pub fn index_of(&self, found: &Resolved<'_>) -> usize {
        self.set
            .syntaxes()
            .iter()
            .position(|syntax| std::ptr::eq(syntax, found.syntax))
            .expect("the syntax came out of this set")
    }

    /// Which definitions are carrying unpacked contexts, one flag per index.
    ///
    /// A definition costs almost nothing until something parses with it: the
    /// set holds it as the bytes it was dumped as, and only the first parse
    /// unpacks those into linked contexts and compiled patterns — a megabyte
    /// or two of them for a language of any size, and Oniguruma's share of
    /// that is not even on this heap. Which is a cache with no end to it: a
    /// session that has opened forty kinds of file is carrying forty
    /// languages' worth of it, however few of them are still open.
    ///
    /// So the worker takes one of these either side of a pass and knows what
    /// that document's colouring had to unpack — including the languages
    /// embedded in it, which is the part nobody could work out from the file's
    /// name.
    ///
    /// Twice a pass, and a `Vec` each time: measured at 214 ns and 335 bytes
    /// per call, against 1.4 ms for the sixty-line pass it brackets. Reusing a
    /// buffer would be a scratch parameter through two call sites to save
    /// three hundredths of a percent, so it allocates.
    pub fn materialized(&self) -> Vec<bool> {
        (0..self.set.syntaxes().len())
            .map(|index| self.set.is_materialized(index))
            .collect()
    }

    /// Give back the contexts of every definition not named here.
    ///
    /// Nothing is lost: the dumped bytes stay, and the next parse with one of
    /// them unpacks it again. So this is the first rule about a cache the user
    /// cannot see — what is held is proportional to what is open, and a
    /// language whose last file was closed stops being paid for.
    ///
    /// Answers how many were given back, which is what the test asserts on.
    pub fn forget_all_but(&mut self, keep: &[usize]) -> usize {
        (0..self.set.syntaxes().len())
            .filter(|index| !keep.contains(index))
            .filter(|&index| self.set.forget_contexts(index))
            .count()
    }

    /// Which tier answered, for a test to assert on. Never used to decide
    /// anything: the point of the tiers is that a caller gets an answer and
    /// does not care where it came from.
    #[cfg(test)]
    pub fn tier_of(&self, found: &Resolved<'_>) -> &'static str {
        match self.source_at(self.index_of(found)) {
            Source::User => "user",
            Source::Sublime => "sublime",
            // Plain Text is `syntect`'s and sits under the third-party ones,
            // in the same tier as far as a lookup is concerned.
            Source::Bat | Source::Syntect => "third-party",
        }
    }

    /// Which syntax colours this document.
    ///
    /// A syntax named outright wins over everything: it is somebody saying
    /// "colour this as Perl", either about this one file from the status bar's
    /// menu or about every file with this extension. Nothing else here is a
    /// statement about *this* set — the `Language` enum knows twenty names and
    /// it knows three hundred — so a name that answers to nothing falls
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
        if deliberate && language != Language::PlainText
            && let Some(found) = by_name() {
                return found;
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
        // regexes for that are cached by `syntect` per set, with no way to ask
        // about a range of it. So the set is asked as a whole, and a `#!` line
        // both a Sublime definition and one of the user's claim goes to
        // whichever comes first — which is the last guess before plain text,
        // and not worth a second regex cache to settle.
        if let Some(syntax) = self.set.find_syntax_by_first_line(first_line) {
            return Resolved {
                set: &self.set,
                syntax,
            };
        }
        Resolved {
            set: &self.set,
            syntax: self.set.find_syntax_plain_text(),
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
    // What the file's *layout* is, so that changing it is not a file this
    // build has to be able to tell from one it wrote. There is one version of
    // this editor and no migrations: a cache written before the metadata dump
    // went in beside the set simply does not match, and the next start pays the
    // four hundred milliseconds once and writes the new one.
    "mark+len+dump+metadump".hash(&mut hasher);
    COMPILED.len().hash(&mut hasher);
    COMPILED_METADATA.len().hash(&mut hasher);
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
        // The metadata counts: a `.tmPreferences` of the user's says what
        // Ctrl+/ inserts in their language, and a cache that predates it would
        // answer with what the set said before they wrote it.
        if path
            .extension()
            .is_none_or(|e| e != "sublime-syntax" && e != "tmPreferences")
        {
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
/// The two dumps are written one after the other with the length of the first
/// in front of them, because a `SyntaxSet` and its metadata are two documents
/// upstream and a `bincode` reader will not tell us where the first one ended.
fn merged_cache(at: &std::path::Path, mark: u64) -> Option<SyntaxSet> {
    let bytes = std::fs::read(at).ok()?;
    let (head, rest) = bytes.split_at_checked(16)?;
    if u64::from_le_bytes(head[..8].try_into().ok()?) != mark {
        return None;
    }
    let len = u64::from_le_bytes(head[8..].try_into().ok()?) as usize;
    let (set, metadata) = rest.split_at_checked(len)?;
    let mut set: SyntaxSet = syntect::dumps::from_uncompressed_data(set).ok()?;
    set.set_metadata(syntect::dumps::from_uncompressed_data(metadata).ok()?);
    Some(set)
}

/// Kept in `session/`, with the other two files the editor writes for itself —
/// the places cache and the undo stacks — because that is what it is: not a
/// preference and not something to hand-edit, just an answer worked out once
/// and worth not working out again. Deleting it costs one slow start.
fn save_merged_cache(path: &std::path::Path, mark: u64, set: &SyntaxSet) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut set_bytes = Vec::new();
    if syntect::dumps::dump_uncompressed_to_writer(set, &mut set_bytes).is_err() {
        return;
    }
    let mut bytes = mark.to_le_bytes().to_vec();
    bytes.extend_from_slice(&(set_bytes.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&set_bytes);
    if syntect::dumps::dump_uncompressed_to_writer(set.metadata(), &mut bytes).is_ok() {
        let _ = std::fs::write(path, bytes);
    }
}

/// The set exactly as the build compiled it, before anything of the user's is
/// layered on. For tests that need to ask what shipping looks like.
#[cfg(test)]
pub fn compiled_set() -> SyntaxSet {
    syntect::dumps::from_uncompressed_data(COMPILED).expect("the compiled-in syntax set")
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
        // Or a `.tmPreferences`: a folder holding only one of those is somebody
        // saying what their comment token is for a language the set already
        // colours, and merging is what puts it in front of the set's answer.
        if path
            .extension()
            .is_some_and(|e| e == "sublime-syntax" || e == "tmPreferences")
        {
            return true;
        }
        entry.file_type().is_ok_and(|t| t.is_dir()) && has_definitions(&path)
    })
}

/// The user's folder mirrored into a staging folder with every
/// `<![CDATA[…]]>` section unwrapped — or `None`, which is what the ordinary
/// folder gets, and then it is read exactly where it lies.
///
/// The same rewrite `build.rs` does to the copies it stages, through the same
/// function, and for the same reason: the plist reader skips CDATA events, so
/// `<string><![CDATA[<!-- ]]></string>` reads back as the empty string and the
/// file quietly answers for nothing. It cannot be done in place — that folder
/// is the user's and nothing here writes to it (the eleventh rule) — so what
/// is rewritten is a copy of it somewhere else.
///
/// Only the two kinds of file `add_from_folder` reads are copied, and only
/// when a section was found: a folder without one pays a walk of the files it
/// was about to be given anyway. The tree's shape is kept, because definitions
/// reference each other by the *end* of the path they were loaded from, and a
/// flattened mirror would break every cross-package `include`.
///
/// A failure anywhere is not an error: the staging folder goes, and the
/// caller reads the user's folder as it is — one CDATA section answering for
/// nothing, exactly as before.
fn staged_without_cdata(dir: &Path) -> Option<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut rewritten = false;
    collect_for_staging(dir, dir, &mut files, &mut rewritten, 0);
    if !rewritten {
        return None;
    }
    // One folder per process, deleted the moment the set is built. Named after
    // the process because two editors are two of these, and a leftover from a
    // process that was killed is not a folder to read files out of.
    let at = std::env::temp_dir().join(format!("murci-tmpreferences-{}", std::process::id()));
    let _ = crate::workers::delete::dir_all(&at);
    for (relative, rewritten) in &files {
        let target = at.join(relative);
        let wrote = target
            .parent()
            .map(std::fs::create_dir_all)
            .transpose()
            .and_then(|_| match rewritten {
                Some(text) => std::fs::write(&target, text),
                None => std::fs::copy(dir.join(relative), &target).map(|_| ()),
            });
        if let Err(e) = wrote {
            eprintln!("syntaxes in {}: staging {}: {e}", dir.display(), relative.display());
            let _ = crate::workers::delete::dir_all(&at);
            return None;
        }
    }
    Some(at)
}

/// Every file under `dir` that `add_from_folder` would read, by its path
/// relative to `root`, with the rewritten text for the ones that hold a CDATA
/// section and `None` for the ones to copy across untouched.
///
/// `rewritten` says whether there was any point at all — a folder where it
/// stays false is one to read where it is.
fn collect_for_staging(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(std::path::PathBuf, Option<String>)>,
    rewritten: &mut bool,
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
        // `file_type` rather than `is_dir`, so a symlinked directory is left
        // alone instead of followed: a folder pointed at its own parent cannot
        // make this walk forever.
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            collect_for_staging(root, &path, out, rewritten, depth + 1);
            continue;
        }
        let Some(extension) = path.extension() else {
            continue;
        };
        let preferences = extension == "tmPreferences";
        if !preferences && extension != "sublime-syntax" {
            continue;
        }
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        // A definition is only ever copied, so it is never read here; a
        // `.tmPreferences` is read, and only kept if there was something in it
        // to do.
        let text = preferences
            .then(|| std::fs::read_to_string(&path).ok())
            .flatten()
            .and_then(|text| match crate::syntax::cdata::uncdata(&text) {
                // Borrowed is "there was nothing to unwrap", which is most
                // files: it goes across as the bytes it already is.
                std::borrow::Cow::Borrowed(_) => None,
                std::borrow::Cow::Owned(text) => Some(text),
            });
        *rewritten |= text.is_some();
        out.push((relative.to_path_buf(), text));
    }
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
    /// The stacks and their indices in one map, rather than a `Vec` of them
    /// beside it: a new stack was being boxed twice, once for each, and a
    /// boxed slice of scopes is an allocation. The table `into_table` hands
    /// over is this map put back in index order, which costs a sort of the
    /// distinct stacks — a few hundred — once per job, and nothing per token.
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
        let id = self.index.len() as u32;
        self.index.insert(Box::from(stack), id);
        id
    }

    /// The table the spans index, in index order. Handed to the map that was
    /// built with it, and never used again.
    pub fn into_table(self) -> Vec<Box<[Scope]>> {
        let mut table: Vec<(u32, Box<[Scope]>)> = self
            .index
            .into_iter()
            .map(|(stack, id)| (id, stack))
            .collect();
        // The ids were handed out in order and are unique, so this is a sort
        // of a permutation and `sort_unstable` has nothing to be unstable
        // about.
        table.sort_unstable_by_key(|(id, _)| *id);
        table.into_iter().map(|(_, stack)| stack).collect()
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
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn one_string_says_what_a_list_used_to() {
        let syntaxes = syntaxes();
        let mut proser = Proser::new("comment, text.html.markdown - markup.raw", "");
        let stack = |source: &str, language: Language, at: usize| -> Vec<Scope> {
            let found = syntaxes.resolve(None, language, None, source);
            let mut parser = syntect::parsing::ParseState::new(found.syntax);
            let mut stack = ScopeStack::new();
            let ops = parser.parse_line(source, found.set).unwrap().ops;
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

    /// Which files are prose and which are code, out of the scope the
    /// definition gives itself. What Return does about a list turns on it, and
    /// YAML is the one that has to come out `false`: it reads as a list and is
    /// not one.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_files_scope_says_whether_it_is_prose() {
        let syntaxes = syntaxes();
        let prose_of = |name: &str| {
            let syntax = syntaxes
                .set()
                .find_syntax_by_name(name)
                .unwrap_or_else(|| panic!("no syntax {name}"));
            syntaxes.rules_for(syntax).text_scope
        };
        for name in ["Markdown", "Plain Text"] {
            assert!(prose_of(name), "{name} is prose");
        }
        for name in ["YAML", "Rust", "Python", "JSON"] {
            assert!(!prose_of(name), "{name} is code");
        }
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
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_syntaxes_named_in_code_are_in_the_set() {
        let syntaxes = syntaxes();
        for name in ["Diff", "Git Commit"] {
            assert!(
                syntaxes.names().iter().any(|n| &*n.name == name),
                "no `{name}` syntax in the set"
            );
        }
    }

    /// Every language the editor names has to exist in the set — a rename
    /// upstream would otherwise quietly downgrade that language to plain text.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn every_language_names_a_syntax_that_exists() {
        let syntaxes = syntaxes();
        for language in Language::ALL {
            let Some(name) = language.syntax_name() else {
                continue;
            };
            assert!(
                syntaxes.first(|s| s.name == name).is_some(),
                "{} claims syntax {name:?}, which is not in the set",
                language.name()
            );
        }
    }

    /// The point of compiling the `.tmPreferences` in: a comment token for the
    /// languages `Language` has no row for, which is three hundred of them.
    ///
    /// Each of these is a file somebody has open and presses Ctrl+/ in, and
    /// before this every one of them did nothing at all. Asked by *file name*
    /// rather than by `Language`, because the enum is exactly the list this
    /// test is about not being limited to.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_language_the_editor_has_no_row_for_still_knows_its_comment() {
        let syntaxes = syntaxes();
        // What the token is, not merely that there is one: a wrong token is
        // worse than none, and these are short enough to write down.
        for (file, token) in [
            ("main.zig", "//"),
            ("default.nix", "#"),
            ("Main.kt", "//"),
            ("main.swift", "//"),
            ("mix.exs", "#"),
            ("Main.hs", "--"),
            ("Dockerfile", "#"),
            ("main.lua", "--"),
            ("CMakeLists.txt", "#"),
            ("main.tf", "#"),
        ] {
            let path = std::path::PathBuf::from(file);
            let found = syntaxes.resolve(None, Language::PlainText, Some(&path), "");
            let rules = syntaxes.rules_for(found.syntax);
            assert_eq!(
                rules.line_comment.as_deref().map(str::trim_end),
                Some(token),
                "{file} came out as {:?}, whose comment token is {:?}",
                found.syntax.name,
                rules.line_comment
            );
        }
    }

    /// How much of the set knows what a comment is, as a floor rather than a
    /// number to hit — this is the change that is invisible when it breaks. A
    /// fetch that stops keeping `.tmPreferences`, a staging step that stops
    /// rewriting them, a dump written and not read: every one of those leaves a
    /// working editor where Ctrl+/ silently does nothing, and no other test
    /// would notice.
    ///
    /// The rest are languages that have no comment to speak of — a CSV, a
    /// `passwd`, a diff, a manpage — and a handful of third-party definitions
    /// upstream ships no preferences for. Neither is a gap this editor can fill
    /// by guessing.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn most_of_the_set_knows_what_a_comment_is() {
        let syntaxes = syntaxes();
        let known = syntaxes
            .set
            .syntaxes()
            .iter()
            .filter(|syntax| !syntax.hidden)
            .filter(|syntax| {
                let rules = syntaxes.rules_for(syntax);
                rules.line_comment.is_some() || rules.block_comment.is_some()
            })
            .count();
        assert!(
            known >= 150,
            "only {known} of the set's syntaxes know a comment token"
        );

        // HTML's is the one worth naming: it is written `<![CDATA[<!-- ]]>`,
        // which the plist reader skips outright, so it arrived as the empty
        // string until `build.rs` learnt to unwrap the section. Fifty-four
        // files are written that way, C++'s and HTML's indentation rules among
        // them, and every one of them answered for nothing.
        let path = std::path::PathBuf::from("index.html");
        let found = syntaxes.resolve(None, Language::PlainText, Some(&path), "");
        assert_eq!(
            syntaxes.rules_for(found.syntax).block_comment,
            Some(("<!-- ".to_string(), " -->".to_string())),
            "HTML's comment token came back empty: the CDATA rewrite is gone"
        );
    }

    /// And the flag beside the marker, read off the real set: Makefile and
    /// fixed-form Fortran ask for column one, Rust and C do not.
    ///
    /// **C is the row that matters.** Its `TM_COMMENT_DISABLE_INDENT_2` says
    /// yes, and that one is about its `/* */` rather than its `//` — so a walk
    /// that read the flag without matching it to the marker it belongs to would
    /// answer `true` here, and every indented `//` in a C file would jump to
    /// column one. This is what says the walk still agrees with the one
    /// `syntect` makes privately to pick the token.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_comment_marker_can_belong_at_the_margin() {
        let syntaxes = syntaxes();
        for (file, margin) in [
            ("Makefile", true),
            ("main.f", true),
            ("main.c", false),
            ("main.rs", false),
        ] {
            let path = std::path::PathBuf::from(file);
            let found = syntaxes.resolve(None, Language::PlainText, Some(&path), "");
            let rules = syntaxes.rules_for(found.syntax);
            assert_eq!(
                rules.line_comment_at_margin, margin,
                "{file} came out as {:?}",
                found.syntax.name
            );
        }
    }

    /// And a language that has no line comment at all says so, rather than
    /// answering with something that would leave a `/*` unclosed.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_language_with_no_line_comment_offers_a_block_one() {
        let syntaxes = syntaxes();
        let path = std::path::PathBuf::from("site.css");
        let found = syntaxes.resolve(None, Language::PlainText, Some(&path), "");
        let rules = syntaxes.rules_for(found.syntax);
        assert_eq!(rules.line_comment, None, "CSS has no line comment");
        assert_eq!(
            rules.block_comment,
            Some(("/*".to_string(), "*/".to_string()))
        );
    }

    /// The indentation rules travel with them, as the pattern text Oniguruma
    /// will read: this is what makes Return in a C-like language land where the
    /// language says rather than under the line above.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_indentation_rules_come_across_and_compile() {
        let syntaxes = syntaxes();
        let path = std::path::PathBuf::from("main.rs");
        let found = syntaxes.resolve(None, Language::Rust, Some(&path), "");
        let rules = syntaxes.rules_for(found.syntax);
        let step = "    ";
        let at = |line: &'static str| crate::syntax::Indenting {
            line,
            indent: "",
            above: None,
            step,
        };
        assert_eq!(
            rules.indent_after(&at("fn main() {")).as_deref(),
            Some(step),
            "a line that opens a block indents the next one"
        );
        assert_eq!(
            rules.indent_after(&at("let x = 1;")),
            None,
            "and one that does not, does not"
        );
        assert!(rules.closes_block("}"), "and a `}}` closes one");

        // C's are the ones worth putting a real engine to: fifty lines of
        // `(?x)` with a named group and a `\g<…>` subexpression call in them,
        // which Oniguruma reads and `regex-syntax` would not — the reason these
        // are matched with `syntect`'s engine and not a second one.
        let path = std::path::PathBuf::from("main.c");
        let found = syntaxes.resolve(None, Language::C, Some(&path), "");
        let rules = syntaxes.rules_for(found.syntax);
        assert!(rules.bracket_indent.is_some(), "C hangs an indent on an `if`");
        // And the `unIndentedLinePattern`s read, which they did not until the
        // spelling was fixed in `vendor/syntect` — the key has a capital I and
        // `rename_all = "camelCase"` cannot produce it, so every one of them was
        // dropped in silence and this asserted 0 for months. The second number
        // is here so that "some of them" cannot pass by the metadata being
        // empty.
        let metadata = self_metadata(&syntaxes);
        assert!(
            metadata.0 > 10,
            "`unIndentedLinePattern` stopped reading: {} scopes carry one",
            metadata.0
        );
        assert!(metadata.1 > 40, "and the patterns that always read, still do");
        // C++ is the file the spelling cost: a `#define` is outside the
        // indentation, so it opens nothing however it ends.
        let path = std::path::PathBuf::from("main.cpp");
        let found = syntaxes.resolve(None, Language::Cpp, Some(&path), "");
        let cpp = syntaxes.rules_for(found.syntax);
        assert!(cpp.unindented_line.is_some(), "C++ excludes lines from the engine");
        // And it is C++'s own pattern, not the one from its
        // `Indentation Rules - Comments`, whose selector is
        // `(source.c | source.c++ | …) & comment.block` and whose whole content
        // is `unIndentedLinePattern: .`. That entry answered for the file until
        // `ScopeSelectors` learned what `&` means, and every line of every C++
        // file came out excluded from the indentation.
        assert_ne!(
            cpp.unindented_line.as_deref(),
            Some("."),
            "a comment-scoped rule is answering for the whole language"
        );
        assert!(
            !cpp.opens_block("#define FOO {"),
            "a macro is not a block"
        );
        assert!(
            cpp.opens_block("void f() {"),
            "and an ordinary brace still opens one"
        );
        // The line after a directive takes its indent from the line above it,
        // not from the directive — which is the whole of "excluded".
        assert_eq!(
            cpp.indent_after(&crate::syntax::Indenting {
                line: "#define FOO 1",
                indent: "",
                above: Some(("void f() {", "")),
                step: "    ",
            }),
            Some("    ".to_string()),
            "the body of the function was forgotten because a `#define` was in it"
        );
        assert_eq!(
            rules
                .indent_after(&crate::syntax::Indenting {
                    line: "if (x)",
                    indent: "",
                    above: None,
                    step,
                })
                .as_deref(),
            Some(step),
            "a braceless `if` indents the line after it"
        );
        assert_eq!(
            rules.indent_after(&crate::syntax::Indenting {
                line: "    bar();",
                indent: "    ",
                above: Some(("if (x)", "")),
                step,
            }),
            Some(String::new()),
            "and the line after that comes back out"
        );
    }

    /// The two flags, against what Sublime Text itself does — every number
    /// here was measured by the `indentation` probe in `tools/sublime-oracle/`
    /// and not reasoned out of the documentation, which does not say what a
    /// language that never mentions a key gets.
    ///
    /// The answer turned out to live in a file we cannot ship: ST's `Default`
    /// package carries a `.tmPreferences` scoped to bare `source` with
    /// `indentParens: true` in it, and that package is closed — it is not in
    /// `sublimehq/Packages`, so `.syntaxes/` will never have it. `rules_for`
    /// supplies the flag half of it, and this is what says so.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_unclosed_bracket_indents_where_sublime_says_it_does() {
        let syntaxes = syntaxes();
        let rules_of = |name: &str, language: Language| {
            let path = std::path::PathBuf::from(name);
            let found = syntaxes.resolve(None, language, Some(&path), "");
            syntaxes.rules_for(found.syntax)
        };
        // Rust's whole `.tmPreferences` is two brace patterns: everything the
        // parens do here is the fallback, and everything the square brackets
        // do not do is its absence.
        let rust = rules_of("main.rs", Language::Rust);
        assert!(rust.indent_parens, "a `source.*` language indents after `(`");
        assert!(!rust.indent_square_brackets, "and does not after `[`");
        // Go and Perl turn both off, and both have an `increaseIndentPattern`
        // that already says when a paren matters — more carefully than counting
        // can, which is the reason they turn it off.
        let go = rules_of("main.go", Language::Go);
        assert!(!go.indent_parens && !go.indent_square_brackets);
        // C and JSON ask for the square brackets.
        let json = rules_of("x.json", Language::Json);
        assert!(json.indent_square_brackets, "JSON indents inside an array");
        let c = rules_of("main.c", Language::C);
        assert!(c.indent_square_brackets);

        // What the flags come to at the keystroke, in the language whose
        // patterns say nothing about either bracket. `x = [1,` is the case that
        // separates the two flags, and `f(g(a),` the one that says the count is
        // a net over the line rather than a search for a bracket at the end of
        // it.
        let step = "    ";
        let at = |line: &'static str| crate::syntax::Indenting {
            line,
            indent: "",
            above: None,
            step,
        };
        assert_eq!(rust.indent_after(&at("foo(a,")).as_deref(), Some(step));
        assert_eq!(rust.indent_after(&at("f(g(a),")).as_deref(), Some(step));
        assert_eq!(rust.indent_after(&at("foo(a);")), None, "nothing is open");
        assert_eq!(rust.indent_after(&at("x = [1,")), None, "`[` is not ours");
        assert_eq!(json.indent_after(&at("x = [1,")).as_deref(), Some(step));
        // Go's pattern indents after `foo(a,` and not after `f(g(a),`, which is
        // exactly what ST does with the flag off — the pattern is the whole
        // answer there.
        assert_eq!(go.indent_after(&at("foo(a,")).as_deref(), Some(step));
        assert_eq!(go.indent_after(&at("f(g(a),")), None);

        // Plain text has no `.tmPreferences` at all, so the fallback never
        // reaches it: ST indents after neither bracket in one, and neither do
        // we. The floor of the whole feature.
        let text = rules_of("notes.txt", Language::PlainText);
        assert!(!text.indent_parens && !text.indent_square_brackets);
        assert_eq!(text.indent_after(&at("foo(")), None);
    }

    /// `preserveIndent` and `indentOnPaste`, which `syntect` dropped before
    /// anything here could read them — the keys were not in `KEYS_WE_USE`.
    ///
    /// Sublime scopes `preserveIndent: true` to `comment` in that same
    /// `Default` package, and the twelve files that carry it are heredocs and
    /// block comments: the default outside them is to lay the lines out again,
    /// which is what ST's own `reindent` was measured doing to a flat block of
    /// Go — 0, 4, 4, 8, 4, 0.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_pasted_block_is_laid_out_the_way_the_language_asks() {
        let syntaxes = syntaxes();
        let path = std::path::PathBuf::from("main.rs");
        let found = syntaxes.resolve(None, Language::Rust, Some(&path), "");
        let rules = syntaxes.rules_for(found.syntax);
        assert!(!rules.preserve_indent, "outside a comment, lines are laid out");
        assert_eq!(rules.indent_on_paste, None);
        let block = "fn f() {\nlet x = 1;\nif x > 0 {\ng();\n}\n}";
        assert_eq!(
            rules.reindent(block, "", "    "),
            "fn f() {\n    let x = 1;\n    if x > 0 {\n        g();\n    }\n}",
            "a flat block comes back the way ST reindents it"
        );
    }

    /// How many of the dump's scopes carry an `unIndentedLinePattern`, and how
    /// many carry an increase pattern — the second number being there so that
    /// "none of them" cannot pass by the metadata being empty.
    fn self_metadata(syntaxes: &Syntaxes) -> (usize, usize) {
        let md = syntaxes.set.metadata();
        let count = |f: &dyn Fn(&syntect::parsing::MetadataItems) -> bool| {
            md.scoped_metadata.iter().filter(|m| f(&m.items)).count()
        };
        (
            count(&|i| i.unindented_line_pattern.is_some()),
            count(&|i| i.increase_indent_pattern.is_some()),
        )
    }

    /// The gap that started all this: a TypeScript file is a real TypeScript
    /// file, not a handful of type names on an uncoloured page.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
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
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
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
        for syntax in &names {
            assert_eq!(
                syntaxes
                    .resolve(Some(&syntax.name), Language::PlainText, None, "")
                    .syntax
                    .name,
                *syntax.name
            );
        }
    }

    /// Resolution walks explicit language, then name, then first line.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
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

    /// Every definition in the set can be parsed with, whichever set it came
    /// out of.
    ///
    /// This is the guard on the merge. Two folders of definitions are linked
    /// into one set, and a reference that resolves to the wrong context is a
    /// failure nothing else catches: nothing fails to build, nothing fails to
    /// load, and some language quietly parses with another language's
    /// contexts. So every syntax is asked to parse a few lines of something,
    /// and a reference that landed anywhere it should not have is a context id
    /// the set cannot resolve.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn every_definition_in_the_set_can_parse() {
        if without_sublimes_definitions("every_definition_in_the_set_can_parse") {
            return;
        }
        let syntaxes = syntaxes();
        let set = syntaxes.set();
        // Punctuation, words, brackets, quotes and a newline: enough to make
        // most definitions push and pop something.
        let lines = ["a {\n", "  \"b\" <c> [1] // d\n", "}\n"];
        let mut checked = 0;
        for syntax in set.syntaxes() {
            let mut state = syntect::parsing::ParseState::new(syntax);
            let mut stack = ScopeStack::new();
            for line in lines {
                let ops = state.parse_line(line, set).map(|out| out.ops).unwrap_or_else(|e| {
                    panic!("{} cannot parse: {e}", syntax.name);
                });
                for (_, op) in &ops {
                    stack.apply(op).unwrap_or_else(|e| {
                        panic!("{} produced an op that will not apply: {e}", syntax.name);
                    });
                }
            }
            checked += 1;
        }
        assert!(checked > 300, "only {checked} definitions in the set");
    }

    /// And the third-party ones still colour what they are for.
    ///
    /// The test above would pass on a set where every reference happened to
    /// resolve to *something*. This one says the something is right: a
    /// language Sublime ships none of has to come out with its own scopes, and
    /// one that embeds another has to reach it.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_third_party_definitions_still_work() {
        let syntaxes = syntaxes();
        let cases: [(&str, Language, &str, &str); 4] = [
            ("a.zig", Language::PlainText, "const x = 1;\n", "source.zig"),
            ("a.kt", Language::PlainText, "val x = \"s\"\n", "source.kotlin"),
            ("a.scss", Language::PlainText, "$a: red;\n", "source.scss"),
            ("a.nix", Language::PlainText, "{ a = 1; }\n", "source.nix"),
        ];
        for (file, language, source, root) in cases {
            let found = syntaxes.resolve(None, language, Some(Path::new(file)), "");
            assert_eq!(syntaxes.tier_of(&found), "third-party", "{file}");
            let mut state = syntect::parsing::ParseState::new(found.syntax);
            let mut stack = ScopeStack::new();
            let ops = state.parse_line(source, found.set).expect("parses").ops;
            let mut scopes: Vec<String> = Vec::new();
            for (_, op) in &ops {
                stack.apply(op).expect("applies");
                scopes.extend(stack.as_slice().iter().map(|s| s.build_string()));
            }
            assert!(
                scopes.iter().any(|s| s.starts_with(root)),
                "{file} produced no {root} scopes: {scopes:?}"
            );
            // Not just the file scope: something in the line has to have been
            // recognised as *something*, which is what a broken reference
            // takes away.
            assert!(
                scopes.iter().any(|s| s.split(' ').count() > 1 || !s.starts_with(root)),
                "{file} came out as one flat scope: {scopes:?}"
            );
        }
    }

    /// A `scope:` reference resolves to Sublime's definition, not to the older
    /// copy underneath it.
    ///
    /// `syntect` resolves one by taking the *last* syntax in the set that
    /// answers, so the order `build.rs` adds them in is what decides this —
    /// and getting it backwards is not loud. It cost C++, Objective-C++,
    /// Python and Ruby a context each, and the only sign was three lines in
    /// the build report.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn an_embed_reaches_sublimes_definition_and_not_the_older_one() {
        if without_sublimes_definitions("an_embed_reaches_sublimes_definition_and_not_the_older_one") {
            return;
        }
        let syntaxes = syntaxes();
        let set = syntaxes.set();
        for scope in ["source.js", "source.css", "source.c", "source.ruby", "text.html.basic"] {
            let found = set
                .find_syntax_by_scope(syntect::parsing::Scope::new(scope).unwrap())
                .unwrap_or_else(|| panic!("nothing answers to {scope}"));
            let at = set
                .syntaxes()
                .iter()
                .position(|s| std::ptr::eq(s, found))
                .expect("in the set");
            assert!(
                at >= SUBLIME_FROM,
                "{scope} resolves to {} at {at}, which is below Sublime's own at {SUBLIME_FROM}",
                found.name
            );
        }
    }

    /// The build says how the set was put together, and the numbers have to
    /// stay sane. A floor and a ceiling rather than exact counts: upstream
    /// adds and removes definitions and this must not fail for that.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_set_is_one_set_and_sublime_is_most_of_it() {
        if without_sublimes_definitions("the_set_is_one_set_and_sublime_is_most_of_it") {
            return;
        }
        let syntaxes = syntaxes();
        // Read into locals: what is being asserted is what the *build* came
        // to, and a constant compared against a literal is an assertion the
        // compiler answers rather than the set.
        let (underneath, total) = (SUBLIME_FROM, syntaxes.count());
        assert!(underneath > 100, "only {underneath} are third-party");
        assert!(
            total - underneath > 150,
            "only {} came from Sublime",
            total - underneath
        );
        // No name is carried twice. It used to be: the third-party set arrived
        // as a linked dump, and a definition of its that another one pointed
        // at by index had to be kept even where Sublime answered for the same
        // language, because there was no re-pointing a baked-in index at
        // Sublime's copy. Read from YAML there is nothing baked in, so the
        // ones Sublime answers for are simply never staged.
        //
        // The assertion is kept the other way round, and the loop under it
        // with it: if a duplicate ever comes back, it must still lose every
        // lookup. That is the whole of what the tiers are for, and it is the
        // thing that would break silently if the order in `build.rs` moved.
        let mut seen: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for syntax in syntaxes.set().syntaxes() {
            *seen.entry(syntax.name.as_str()).or_default() += 1;
        }
        let doubled: Vec<&str> = seen
            .iter()
            .filter(|(_, count)| **count > 1)
            .map(|(name, _)| *name)
            .collect();
        assert!(
            doubled.is_empty(),
            "{doubled:?} are in the set twice — one definition per language was the point"
        );
        for name in doubled {
            let found = syntaxes
                .first(|s| s.name == name)
                .unwrap_or_else(|| panic!("{name} is in the set but answers to nothing"));
            let at = syntaxes.index_of(&found);
            // Index 0 is the plain-text definition `build.rs` adds itself,
            // because Sublime keeps that one in the older `.tmLanguage` format
            // and it is therefore not among the files we read. Everything else
            // has to be answered by Sublime's own or by the user's.
            assert!(
                at == 0 || at >= SUBLIME_FROM,
                "{name} is carried twice and the copy at {at} answers, \
                 below Sublime's own at {SUBLIME_FROM}"
            );
        }
    }

    /// `vendor/syntect` is still the patched copy.
    ///
    /// Every one of the five changes is invisible when it is lost: the build
    /// succeeds, the set loads, and files simply come out coloured worse — or,
    /// for one of them, an editor that hangs on a Perl file. So each is looked
    /// for by name, in the file it lives in, and re-vendoring without one of
    /// them fails here rather than a year from now.
    ///
    /// `vendor/syntect/FORK.md` says what each change is and how to put it
    /// back, and every change site is marked `MURCI FORK` so that what
    /// differs from upstream is one `grep` away.
    #[test]
    fn the_vendored_parser_is_still_patched() {
        for (what, file, marker) in [
            (
                "the literal prefilter",
                include_str!("../../vendor/syntect/src/parsing/regex.rs"),
                "enum Prefilter",
            ),
            (
                "the unfiltered regex a backreference pattern gets",
                include_str!("../../vendor/syntect/src/parsing/syntax_definition.rs"),
                "Regex::new_unfiltered",
            ),
            (
                "the scope-selector grammar: `&`, and grouping",
                include_str!("../../vendor/syntect/src/highlighting/selector.rs"),
                "enum SelectorExpr",
            ),
            (
                "the `unIndentedLinePattern` spelling, which is not camelCase",
                include_str!("../../vendor/syntect/src/parsing/metadata.rs"),
                "rename = \"unIndentedLinePattern\"",
            ),
            (
                "the indentation keys `KEYS_WE_USE` dropped before they could be read",
                include_str!("../../vendor/syntect/src/parsing/metadata.rs"),
                "\"indentSquareBrackets\"",
            ),
            (
                "the uncompressed dump writer",
                include_str!("../../vendor/syntect/src/dumps.rs"),
                "dump_uncompressed_to_writer",
            ),
            (
                "Sublime Text's limit on non-consuming actions at one position",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "NON_CONSUMING_ACTION_LIMIT",
            ),
            (
                "the bound on a zero-width escape that will not stop firing",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "ZERO_WIDTH_ESCAPE_FIRE_LIMIT",
            ),
            (
                "a `fail` with nowhere to rewind to being a rule, not a full stop",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn can_rewind_to",
            ),
            (
                "`extends` resolving to the last matching path, not the first",
                include_str!("../../vendor/syntect/src/parsing/syntax_set.rs"),
                "path_syntaxes.iter().rev()",
            ),
            (
                "the Restore before the Pop when a `pop: N + set:` unwinds more than one frame",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "let restore_first = restore && set_pop_count > 1",
            ),
            (
                "a cross-line correction saying which line it is for",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "pub replayed: Vec<(usize, Vec<(usize, ScopeStackOp)>)>",
            ),
            (
                "a set emitting its Clear before the trigger whenever it can",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn early_set_clear",
            ),
            (
                "an exhausted branch point handing the position back to its context",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "skipped_branches: Vec<(usize, String)>",
            ),
            (
                "a frame remembering how much of its meta_content_scope was never pushed",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn mcs_replaced_by_embed_scope",
            ),
            (
                "a replay saying which line it is replaying",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "replay_line: Option<Replay>",
            ),
            (
                "an applied prototype being read before the context it is applied to",
                include_str!("../../vendor/syntect/src/parsing/syntax_definition.rs"),
                "// MURCI FORK: the included context goes on first,",
            ),
            (
                "the captures being narrowed once the variables are final",
                include_str!("../../vendor/syntect/src/parsing/yaml_load.rs"),
                "fn filter_captures_to_consuming_groups",
            ),
            (
                "a declaring parent outranking one that only inherited it",
                include_str!("../../vendor/syntect/src/parsing/syntax_set.rs"),
                "let mut context_depth: HashMap<usize, HashMap<String, usize>>",
            ),
            (
                "the no-prototype walk stopping at an embed",
                include_str!("../../vendor/syntect/src/parsing/syntax_set.rs"),
                "// MURCI FORK: an `embed:` is where the walk",
            ),
            (
                "a pop restoring what it cleared before it unwinds",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "if pop_count > 1 && cur_context.clear_scopes.is_some()",
            ),
            (
                "the loop guard armed over the range a push reached",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "let armed_pre = {",
            ),
            (
                "one liveness predicate for a branch point",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn branch_point_is_live",
            ),
            (
                "an escape ending the text the embedded syntax reads",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "let haystack = if search_end < line.len()",
            ),
            (
                "an extends pushing the child's file scope and not the parent's too",
                include_str!("../../vendor/syntect/src/parsing/syntax_set.rs"),
                "// MURCI FORK: a child that does not declare `main`",
            ),
            (
                "a pop-and-set unwinding one frame at a time",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "// MURCI FORK: then the frames a `pop: N + set:`",
            ),
            (
                "a pop-and-branch unwinding on the retry as well as the first firing",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn lookahead_unwind_ops",
            ),
            (
                "a branch that runs out on an earlier line handing the position back",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "skip: Option<(usize, String)>,",
            ),
            (
                "an empty component of a scope name not being an atom",
                include_str!("../../vendor/syntect/src/parsing/scope.rs"),
                ".filter(|a| !a.is_empty())",
            ),
            (
                "no branch point at the end of a replayed line",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "&& self.replay_line.is_some()\n                && match_end >= line.len()",
            ),
            (
                "the rewind at column 0 of an empty line going to the end of it",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "match_start_pos == 0 && line.len() <= 1 && line.trim().is_empty()",
            ),
            (
                "the version 1 capture that begins before the last one that applied",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "if cap_start < last_start {",
            ),
            (
                "the summed `clear_scopes` of a version 1 multi-context push",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn summed_push_clear",
            ),
            (
                "the version 1 escape that is outside the context holding the embed",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "let v1_host_metas",
            ),
            (
                "the empty `main` a refused `extends` is given",
                include_str!("../../vendor/syntect/src/parsing/syntax_set.rs"),
                "let broken: BTreeSet<usize>",
            ),
            (
                "the meta scopes a `pop: N + embed:`'s escape still wears",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "let holder_metas = match (v1, holder)",
            ),
            (
                "the search cache that knows where each search began",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "HashMap<*const MatchPattern, (usize, Option<Region>)",
            ),
            (
                "a branch point's prefix copied when its line is done",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "fn take_prefixes",
            ),
            (
                "a context's patterns walked once",
                include_str!("../../vendor/syntect/src/parsing/syntax_definition.rs"),
                "fn pattern_runs",
            ),
            (
                "a line parsed a slice at a time",
                include_str!("../../vendor/syntect/src/parsing/parser.rs"),
                "pub fn parse_line_pausable",
            ),
        ] {
            assert!(
                file.contains(marker),
                "vendor/syntect has been re-vendored without {what} — see \
                 vendor/syntect/FORK.md and workflow rule 5"
            );
        }

        // Every change carries the marker, so `grep MURCI FORK` is the
        // whole diff against upstream and this file cannot silently become the
        // only record of it.
        let marked: usize = [
            include_str!("../../vendor/syntect/src/parsing/parser.rs"),
            include_str!("../../vendor/syntect/src/parsing/regex.rs"),
            include_str!("../../vendor/syntect/src/parsing/syntax_set.rs"),
            include_str!("../../vendor/syntect/src/parsing/syntax_definition.rs"),
            include_str!("../../vendor/syntect/src/parsing/yaml_load.rs"),
            include_str!("../../vendor/syntect/src/parsing/metadata.rs"),
            include_str!("../../vendor/syntect/src/parsing/scope.rs"),
            include_str!("../../vendor/syntect/src/highlighting/selector.rs"),
            include_str!("../../vendor/syntect/src/dumps.rs"),
        ]
        .iter()
        .map(|file| file.matches("MURCI FORK").count())
        .sum();
        assert!(
            marked >= 32,
            "only {marked} places in vendor/syntect are marked as ours — a \
             re-vendor has dropped some of the fork"
        );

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
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_merged_folder_is_only_merged_once() {
        let root = crate::testing::temp_root().join("murci-syntax-cache");
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        let definition = |body: &str| {
            std::fs::write(
                root.join("syntaxes/Mine.sublime-syntax"),
                format!(
                    "%YAML 1.2\n---\nname: Mine Alone\nscope: source.mine\n\
                     file_extensions: [mine]\ncontexts:\n  main:\n    - match: {body}\n\
                     \x20     scope: keyword.mine\n"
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

    /// Each definition knows which reading of Sublime's rules it was written
    /// against, and knows it wherever the set came from.
    ///
    /// Nothing acts on this yet — the parser still reads all five behaviours
    /// the version 1 way — so what is asserted is the plumbing, which is the
    /// part that can be silently wrong. The version cannot travel in a dump
    /// (`SyntaxReference::version` says why), so it is written beside one and
    /// put back on load, and there are two dumps: the one compiled in and the
    /// merged-folder cache in the user's own folder. A table that reaches the
    /// first and not the second would work perfectly on every install with an
    /// empty `syntaxes/` folder, which is nearly all of them.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_definition_carries_the_version_it_was_written_against() {
        if without_sublimes_definitions("a_definition_carries_the_version_it_was_written_against") {
            return;
        }
        let syntaxes = syntaxes();
        let two = syntaxes
            .set()
            .syntaxes()
            .iter()
            .filter(|syntax| syntax.version == 2)
            .count();
        // 172 of upstream's 198 declare it today. A floor, because upstream
        // moves — but a high one, because "the table is all ones" is the way
        // this breaks and it would sail past a floor of one.
        assert!(two > 100, "only {two} definitions came out as version 2");
        assert!(
            syntaxes
                .set()
                .syntaxes()
                .iter()
                .all(|syntax| syntax.version == 1 || syntax.version == 2),
            "a version nobody has defined got in"
        );
        // The third-party ones say for themselves now, and some of them say
        // 2 — they are read from YAML like Sublime's, so `version:` reaches
        // the parser rather than being whatever a dump was built against.
        // That is the point of fetching them as source, and this is where it
        // shows: nothing in this range is allowed to be a version *nobody*
        // declared, and the range is not allowed to be empty.
        let older = &syntaxes.set().syntaxes()[SYNTECT_UPTO..SUBLIME_FROM];
        assert!(!older.is_empty(), "no third-party definitions in the set");
        assert!(
            older.iter().all(|syntax| syntax.version == 1 || syntax.version == 2),
            "a third-party definition came out with a version nobody declared"
        );

        // And through the user's folder, which is the other dump. The
        // definition here declares version 2, so the table cannot come from
        // the build: it has to have survived being merged, written to
        // `session/syntaxes.bin` and read back out of it.
        let root = crate::testing::temp_root().join(format!(
            "murci-syntax-versions-{}",
            std::process::id()
        ));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        std::fs::write(
            root.join("syntaxes/Versioned.sublime-syntax"),
            "%YAML 1.2\n---\nname: Versioned\nversion: 2\nscope: source.versioned\nfile_extensions: [versioned]\ncontexts:\n  main:\n    - match: 'v'\n      scope: keyword.versioned\n",
        )
        .unwrap();

        for pass in ["merged", "out of the cache"] {
            let syntaxes = Syntaxes::load_from(Some(&root));
            let found =
                syntaxes.resolve(None, Language::PlainText, Some(Path::new("a.versioned")), "");
            assert_eq!(found.syntax.name, "Versioned");
            assert_eq!(found.syntax.version, 2, "the user's definition, {pass}");
            let ours = syntaxes
                .set()
                .syntaxes()
                .iter()
                .filter(|syntax| syntax.version == 2)
                .count();
            assert!(ours > two, "ours lost their versions {pass}: {ours} of {two}");
        }

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A definition of the user's that does not load costs them that file and
    /// nothing else.
    ///
    /// `add_from_folder` gives up on the whole folder at the first file it
    /// cannot read, so a typo in one of the user's definitions would otherwise
    /// take every definition with it — an editor that colours nothing at all
    /// because of a stray tab character. The fallback is the compiled set,
    /// which is every language except theirs.
    ///
    /// Untested until now, and it is the path a user actually meets: the
    /// common case for that folder is somebody writing a definition, which
    /// means getting it wrong at least once.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_user_definition_that_does_not_load_costs_only_itself() {
        let root = crate::testing::temp_root().join(format!(
            "murci-syntax-broken-{}",
            std::process::id()
        ));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        std::fs::write(
            root.join("syntaxes/Broken.sublime-syntax"),
            "%YAML 1.2\n---\nname: Broken\nscope: source.broken\ncontexts:\n  not_main:\n    - match: 'x'\n",
        )
        .unwrap();

        let syntaxes = Syntaxes::load_from(Some(&root));
        assert!(
            syntaxes.count() > 300,
            "one bad file cost the whole set: {} definitions left",
            syntaxes.count()
        );
        let rust = syntaxes.resolve(None, Language::PlainText, Some(Path::new("a.rs")), "");
        assert_eq!(rust.syntax.name, "Rust", "and the set still answers");
        assert!(
            syntaxes.set().find_syntax_by_name("Broken").is_none(),
            "a definition with no main context was loaded anyway"
        );

        // And it *is* written down. The merge happened — one file was skipped
        // and the rest of the folder went in — so what the cache holds is what
        // this start came to, and the next start is entitled to read it back
        // rather than pay four hundred milliseconds to be told the same thing.
        // (It used to be the other way round: a folder with a bad file in it
        // failed as a folder, so there was nothing worth caching.)
        assert!(
            root.join("session/syntaxes.bin").exists(),
            "the merge that did happen was not written down"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A definition of the user's whose parent is another version still opens
    /// the file — it does not take the editor with it.
    ///
    /// The reference says the versions must match ("There are no enforced
    /// limits on extending, other than that all syntaxes must share the same
    /// version"). It does not say the editor may fall over when they do not,
    /// and it did: `resolve_extends` refuses the inheritance, warns, and walks
    /// away, so a definition that is *nothing but* an `extends` reached the set
    /// with no contexts at all — no `main`, no `__start` — and
    /// `ParseState::new` indexes `context_ids()["__start"]`. The first line of
    /// the first file that resolved to it panicked.
    ///
    /// It is not a contrived file. `extends: Packages/Java/Java.sublime-syntax`
    /// without repeating Java's `version: 2` is the whole of it, and 172 of the
    /// definitions in the set declare 2. Change 33 gives a refused child the
    /// empty `main` the missing-parent path already gave one.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_user_definition_whose_parent_is_another_version_still_opens() {
        let root = crate::testing::temp_root().join(format!(
            "murci-syntax-mismatch-{}",
            std::process::id()
        ));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        // Java ships as version 2; this one does not say, so it is version 1.
        std::fs::write(
            root.join("syntaxes/MyJava.sublime-syntax"),
            "%YAML 1.2\n---\nname: MyJava\nscope: source.myjava\n\
             file_extensions: [myjava]\nextends: Packages/Java/Java.sublime-syntax\n",
        )
        .unwrap();

        let syntaxes = Syntaxes::load_from(Some(&root));
        assert!(syntaxes.count() > 300, "the folder cost the whole set");
        let found = syntaxes.resolve(None, Language::PlainText, Some(Path::new("a.myjava")), "");
        let mut state = syntect::parsing::ParseState::new(found.syntax);
        let parsed = state
            .parse_line("class A {}\n", syntaxes.set())
            .expect("a refused child still parses");
        // It colours nothing, which is what a definition with no contexts of
        // its own means — and is the honest answer to a file that says its
        // parent is a version it is not.
        assert!(
            parsed.ops.len() <= 1,
            "something was coloured by a definition that inherited nothing: {:?}",
            parsed.ops
        );
        // And the rest of the set is untouched.
        let rust = syntaxes.resolve(None, Language::PlainText, Some(Path::new("a.rs")), "");
        assert_eq!(rust.syntax.name, "Rust");

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A `.tmPreferences` of the user's written with a `<![CDATA[…]]>` section
    /// in it answers, rather than answering with nothing.
    ///
    /// The plist reader downstream skips CDATA events outright, so a comment
    /// token written that way — which is how a token holding a `<` has to be
    /// written — read back as the empty string, and the file the user wrote
    /// silently said nothing. The build already staged its own copies through
    /// `cdata::uncdata`; this is the same rewrite over a mirror of the user's
    /// folder, since that folder is not ours to write to.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_user_tmpreferences_with_cdata_still_answers() {
        let root = crate::testing::temp_root().join(format!(
            "murci-syntax-cdata-{}",
            std::process::id()
        ));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        std::fs::write(
            root.join("syntaxes/Rust.tmPreferences"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
	<key>scope</key>
	<string><![CDATA[source.rust]]></string>
	<key>settings</key>
	<dict>
		<key>shellVariables</key>
		<array>
			<dict>
				<key>name</key>
				<string>TM_COMMENT_START</string>
				<key>value</key>
				<string><![CDATA[<!-- ]]></string>
			</dict>
		</array>
	</dict>
</dict>
</plist>
"#,
        )
        .unwrap();

        let syntaxes = Syntaxes::load_from(Some(&root));
        let found = syntaxes.resolve(None, Language::Rust, None, "");
        assert_eq!(
            syntaxes.rules_for(found.syntax).line_comment.as_deref(),
            Some("<!-- "),
            "the user's comment token read back as nothing"
        );

        // And the folder it was read out of is the user's, untouched: what was
        // rewritten is a copy, and the copy is gone by the time the set is
        // built.
        assert!(
            std::fs::read_to_string(root.join("syntaxes/Rust.tmPreferences"))
                .unwrap()
                .contains("<![CDATA["),
            "the user's own file was rewritten"
        );
        assert!(
            !crate::testing::temp_root()
                .join(format!("murci-tmpreferences-{}", std::process::id()))
                .exists(),
            "the staging folder was left behind"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// Building the set writes **one** file into the user's folder — its own
    /// cache — and touches nothing else in it.
    ///
    /// The folder is the user's (the eleventh rule) and `session/syntaxes.bin`
    /// is the exception that already existed: not a preference and not
    /// anything to hand-edit, just the four hundred milliseconds of merging
    /// worked out once. Everything else in there was put there by them.
    ///
    /// The way this goes wrong is a staging step deciding it may rewrite what
    /// it is reading — a `.tmPreferences` with a CDATA section is exactly the
    /// temptation, and `staged_without_cdata` mirrors the folder elsewhere
    /// rather than touching it. So the test is a folder with one of each kind
    /// of file in it, byte for byte, before and after.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn building_the_set_writes_nothing_of_the_users_but_its_own_cache() {
        let root = crate::testing::temp_root().join(format!(
            "murci-syntax-untouched-{}",
            std::process::id()
        ));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes/Mine")).unwrap();
        let files = [
            (
                "syntaxes/Mine.sublime-syntax",
                "%YAML 1.2\n---\nname: Mine Alone\nscope: source.mine\nfile_extensions: [mine]\ncontexts:\n  main:\n    - match: 'x'\n      scope: keyword.mine\n",
            ),
            (
                // With a section in it, so the staging path runs.
                "syntaxes/Mine.tmPreferences",
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n<key>scope</key><string><![CDATA[source.mine]]></string>\n<key>settings</key><dict><key>shellVariables</key><array><dict>\n<key>name</key><string>TM_COMMENT_START</string>\n<key>value</key><string><![CDATA[<# ]]></string>\n</dict></array></dict></dict></plist>\n",
            ),
            ("syntaxes/Mine/README.md", "notes of my own\n"),
        ];
        for (name, text) in files {
            std::fs::write(root.join(name), text).unwrap();
        }

        let syntaxes = Syntaxes::load_from(Some(&root));
        assert_eq!(
            syntaxes
                .resolve(None, Language::PlainText, Some(Path::new("a.mine")), "")
                .syntax
                .name,
            "Mine Alone",
            "the folder was not merged, so this proves nothing about it"
        );

        for (name, text) in files {
            assert_eq!(
                std::fs::read_to_string(root.join(name)).unwrap(),
                text,
                "{name} is the user's and the build rewrote it"
            );
        }
        let mut left: Vec<String> = Vec::new();
        walk_names(&root, &root, &mut left);
        left.sort();
        let mut wanted: Vec<String> = files.iter().map(|(name, _)| name.to_string()).collect();
        wanted.push("session/syntaxes.bin".to_string());
        wanted.sort();
        assert_eq!(
            left, wanted,
            "the build left something behind in the user's folder"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// Every file under `dir`, by its path relative to `root`, with `/` as the
    /// separator whatever the platform writes.
    fn walk_names(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                true => walk_names(root, &path, out),
                false => out.push(
                    path.strip_prefix(root)
                        .unwrap_or(&path)
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/"),
                ),
            }
        }
    }

    /// The set is built in one order and looked up in the *opposite* one, and
    /// both halves are load-bearing.
    ///
    /// In the set: third-party first, Sublime's on top, the user's last —
    /// because `syntect` resolves a `scope:` reference with `find_id`, which
    /// takes the **last** match, so an embed reaches Sublime's JavaScript and
    /// a definition of the user's stands in for whichever of ours it names.
    /// By name or extension: the user's first, then Sublime's, then the rest —
    /// because there the most specific answer has to win, and that is
    /// [`Syntaxes::tiers`], walked first-answer-wins.
    ///
    /// Assuming the two orders are the same is the mistake this is here to
    /// fail: they are deliberately opposite, and nothing about a set that has
    /// been reordered *says* so — the lookups simply start answering with the
    /// other copy.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_tiers_are_the_reverse_of_the_order_the_set_was_built_in() {
        let syntaxes = syntaxes();
        let all = syntaxes.count();
        // The build's boundaries, in the order it added them.
        assert!(
            SYNTECT_UPTO <= SUBLIME_FROM && SUBLIME_FROM <= syntaxes.user_from,
            "the set was not built third-party, then Sublime's, then the user's: \
             syntect up to {SYNTECT_UPTO}, Sublime from {SUBLIME_FROM}, the \
             user's from {}",
            syntaxes.user_from
        );

        // And the lookup order is that walked backwards, whole: three ranges,
        // each starting where the next ends, covering every index exactly
        // once. A gap is a definition no name can reach; an overlap is one
        // that answers twice.
        let tiers = syntaxes.tiers();
        assert_eq!(tiers[0].end, all, "the first tier does not end at the set");
        assert_eq!(tiers[0].start, tiers[1].end);
        assert_eq!(tiers[1].start, tiers[2].end);
        assert_eq!(tiers[2].start, 0, "the last tier does not reach the start");
        assert_eq!(
            tiers.iter().map(|tier| tier.len()).sum::<usize>(),
            all,
            "the tiers do not cover the set exactly: {tiers:?}"
        );

        // The tiers and `source_at` are two answers to the same question, and
        // a reorder that moved one and not the other would leave the status
        // bar naming a source that is not the one that answered.
        for (rank, tier) in tiers.iter().enumerate() {
            for at in tier.clone() {
                assert_eq!(
                    syntaxes.tier_rank(at),
                    rank,
                    "index {at} is in tier {rank} and ranks as {}",
                    syntaxes.tier_rank(at)
                );
            }
        }
        assert_eq!(syntaxes.source_at(0), Source::Syntect);
        if SUBLIME_FROM < all {
            assert_eq!(syntaxes.source_at(SUBLIME_FROM), Source::Sublime);
        }
        if SYNTECT_UPTO < SUBLIME_FROM {
            assert_eq!(syntaxes.source_at(SYNTECT_UPTO), Source::Bat);
        }
    }

    /// A definition of the user's stands in for the one we ship.
    ///
    /// The first tier, and the one nothing checked. The other user-folder test
    /// drops in `Mine Alone`, a format nothing else claims — which is the
    /// common case and not the case the tier order exists for. This is the
    /// other one: a `Rust.sublime-syntax` in the user's folder has to beat
    /// ours, by extension, by the name the Language menu asks for, and by the
    /// name the status bar's list offers. Whichever way it is asked, the answer
    /// is the file the user put there.
    ///
    /// It holds with or without upstream: the set underneath is Sublime's Rust
    /// or the third-party set's, and the user's beats either.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_definition_of_the_users_stands_in_for_the_one_we_ship() {
        let root = crate::testing::temp_root().join(format!(
            "murci-syntax-override-{}",
            std::process::id()
        ));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("syntaxes")).unwrap();
        std::fs::write(
            root.join("syntaxes/Rust.sublime-syntax"),
            "%YAML 1.2\n---\nname: Rust\nscope: source.rust\nfile_extensions: [rs]\n\
             contexts:\n  main:\n    - match: 'fn'\n      scope: keyword.mine.rust\n",
        )
        .unwrap();

        let syntaxes = Syntaxes::load_from(Some(&root));
        for found in [
            syntaxes.resolve(None, Language::PlainText, Some(Path::new("a.rs")), ""),
            syntaxes.resolve(None, Language::Rust, None, ""),
            syntaxes.resolve(Some("Rust"), Language::PlainText, None, ""),
        ] {
            assert_eq!(found.syntax.name, "Rust");
            assert_eq!(
                syntaxes.tier_of(&found),
                "user",
                "ours answered instead of the user's, at {}",
                syntaxes.index_of(&found)
            );
        }

        // And it is theirs that colours the file — the tier saying "user" is
        // an index, and an index is not a scope on the screen.
        let found = syntaxes.resolve(None, Language::PlainText, Some(Path::new("a.rs")), "");
        let mut state = syntect::parsing::ParseState::new(found.syntax);
        let mut stack = ScopeStack::new();
        let mut seen = Vec::new();
        for (_, op) in state.parse_line("fn\n", found.set).expect("parses").ops {
            stack.apply(&op).expect("applies");
            seen.extend(stack.as_slice().iter().map(|s| s.build_string()));
        }
        assert!(
            seen.iter().any(|s| s.contains("keyword.mine.rust")),
            "the user's definition answered and then did not colour: {seen:?}"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The languages Sublime maintains itself are coloured by Sublime's own
    /// definitions, which is the whole point of fetching them: a definition
    /// that lost to a third-party copy would be a tier that does nothing.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn sublime_answers_for_the_languages_it_ships() {
        if without_sublimes_definitions("sublime_answers_for_the_languages_it_ships") {
            return;
        }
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
    /// half: dropping the third-party set for being older would drop a hundred
    /// languages Sublime has never had a definition for.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_third_party_set_answers_for_what_sublime_does_not() {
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
            assert_eq!(syntaxes.tier_of(&found), "third-party", "{file}");
        }
    }

    /// The set the build compiled in is a set, not a handful of leftovers.
    ///
    /// A floor rather than a number: upstream adds and removes definitions and
    /// this must not fail for that. What it catches is the build quietly
    /// producing nothing — no network and no cache, a rewrite that started
    /// throwing away every file — which otherwise shows up as a language
    /// nobody noticed had gone back to the third-party copy.
    #[test]
    fn the_build_kept_what_it_fetched() {
        if without_sublimes_definitions("the_build_kept_what_it_fetched") {
            return;
        }
        assert!(
            counted("definitions") > 150,
            "the upstream set is nearly empty:\n{REPORT}"
        );
        assert!(
            counted("skipped") < 10,
            "too many definitions were skipped:\n{REPORT}"
        );
    }

    /// A file with no extension the editor knows still gets coloured, because
    /// the syntax set is far wider than the `Language` menu.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_language_the_enum_never_heard_of_still_colours() {
        let syntaxes = syntaxes();
        for (file, expected) in [("main.zig", "Zig"), ("flake.nix", "Nix"), ("a.kt", "Kotlin")] {
            let syntax = syntaxes.resolve(None, Language::PlainText, Some(Path::new(file)), "");
            assert_eq!(syntax.syntax.name, expected, "{file}");
        }
    }
}

/// What `vendor/syntect` does that upstream does not, on definitions written
/// here for the purpose.
///
/// Its own module, and deliberately apart from the tests above: none of these
/// is about the editor, the set the build compiled, or what upstream shipped
/// this week. Each one takes a handful of lines of YAML, builds a set out of
/// them, and asks the forked parser a question — so they answer in
/// microseconds, they answer the same on a machine with no network, and when
/// one fails it is the fork that is wrong and not the definitions.
///
/// The happy paths for `branch`/`fail` are elsewhere, in
/// `workers::highlight`: `a_definition_may_read_the_same_text_two_ways` and
/// `css_tells_a_property_from_a_selector` run real CSS and TypeScript through
/// the real set, which is the other half of the claim. What is here is the
/// edges — the readings running out, a `fail` for a branch point that was
/// never opened, one opened on a line that is already gone, and more branch
/// points on one line than the parser will hold.
#[cfg(test)]
mod fork_tests {
    use syntect::parsing::{
        ParseState, ScopeStack, SyntaxDefinition, SyntaxSet, SyntaxSetBuilder,
    };

    /// A set holding just these definitions, linked.
    fn set_of(definitions: &[&str]) -> SyntaxSet {
        let mut builder = SyntaxSetBuilder::new();
        builder.add_plain_text_syntax();
        for yaml in definitions {
            builder.add(
                SyntaxDefinition::load_from_str(yaml, true, None).expect("the definition loads"),
            );
        }
        builder.build()
    }

    /// A `ParseState` is only valid against the set its syntax came from, and
    /// the wrong set does not fail — it answers.
    ///
    /// A context reference is an *index* — `ContextId { syntax_index,
    /// context_index }` — so handing the parser a syntax out of one set and
    /// another set to resolve against is not a type error, not a runtime error
    /// and not a warning: whatever sits at that index answers, and the file
    /// comes out coloured by a definition nobody chose. That is why
    /// [`Resolved`] carries the two together and why nothing here passes a
    /// `&SyntaxReference` around on its own.
    ///
    /// Loud only when the other set is *shorter* than the index, which is the
    /// half that would have been noticed anyway.
    #[test]
    fn a_parse_state_answers_to_whichever_set_it_is_given() {
        // Two definitions that agree about everything a lookup can see — the
        // name, the scope, the extension, the shape of the contexts — and
        // disagree only about the colours they hand out.
        let mine = "%YAML 1.2\n---\nname: One\nscope: source.one\nfile_extensions: [one]\ncontexts:\n  main:\n    - match: 'a'\n      scope: keyword.a.mine\n      push: inner\n  inner:\n    - match: 'b'\n      scope: keyword.b.mine\n      pop: true\n";
        let theirs = "%YAML 1.2\n---\nname: One\nscope: source.one\nfile_extensions: [one]\ncontexts:\n  main:\n    - match: 'a'\n      scope: keyword.a.theirs\n      push: inner\n  inner:\n    - match: 'b'\n      scope: keyword.b.theirs\n      pop: true\n";
        let ours = set_of(&[mine]);
        let other = set_of(&[theirs]);
        let syntax = ours.find_syntax_by_name("One").expect("the syntax");

        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        let mut seen = Vec::new();
        for op in state
            .parse_line("ab", &other)
            .expect("no error: that is the point")
            .ops
        {
            stack.apply(&op.1).expect("the op applies");
            seen.push(
                stack
                    .as_slice()
                    .iter()
                    .map(|scope| scope.build_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        assert!(
            seen.iter().any(|one| one.contains("keyword.a.theirs")),
            "the other set did not answer after all: {seen:?}"
        );
        assert_ne!(
            seen,
            scopes(&ours, "One", "ab"),
            "the two sets are indistinguishable, so this proves nothing"
        );

        // And the one case that is loud: an index past the end of the set it
        // was given. Worth pinning because it is what makes the silent case
        // look survivable — most of the time it is not this.
        let empty = set_of(&[]);
        let mut state = ParseState::new(syntax);
        assert!(
            state.parse_line("ab", &empty).is_err(),
            "a set too short to hold the index answered anyway"
        );
    }

    /// Every scope stack the line passes through, as strings.
    ///
    /// Per operation rather than at the end: the stack at the end of a line is
    /// back at the root and says nothing about what happened along the way.
    fn scopes(set: &SyntaxSet, name: &str, line: &str) -> Vec<String> {
        let syntax = set
            .find_syntax_by_name(name)
            .unwrap_or_else(|| panic!("no syntax {name}"));
        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        let mut seen = Vec::new();
        for op in state.parse_line(line, set).expect("the line parses").ops {
            stack.apply(&op.1).expect("the op applies");
            seen.push(
                stack
                    .as_slice()
                    .iter()
                    .map(|scope| scope.build_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        seen
    }

    /// Two contexts that include each other are a cycle the include walk
    /// followed forever, inside the first `parse_line` (upstream's #709).
    #[test]
    fn contexts_that_include_each_other_still_parse() {
        let set = set_of(&["%YAML 1.2\n---\nname: Cycle\nscope: source.cycle\ncontexts:\n  main:\n    - include: loop\n  loop:\n    - include: main\n    - match: 'a'\n      scope: keyword.a\n"]);
        assert!(
            scopes(&set, "Cycle", "ba\n").iter().any(|one| one.contains("keyword.a")),
            "the rule behind the cycle never answered"
        );
    }

    /// Non-consuming actions that grow the stack or skip the depth a loop
    /// guard is armed at: upstream's #712 and #656, each a hang there.
    #[test]
    fn non_consuming_cycles_upstream_hangs_on_end_here() {
        for yaml in [
            "%YAML 1.2\n---\nname: Grow\nscope: source.grow\ncontexts:\n  main:\n    - match: '(?=x)'\n      set: [main, main]\n",
            "%YAML 1.2\n---\nname: Skip\nscope: source.skip\ncontexts:\n  main:\n    - match: ''\n      push: [a, b, c]\n  a: []\n  b:\n    - match: ''\n      pop: 2\n  c:\n    - match: ''\n      pop: 1\n",
            "%YAML 1.2\n---\nname: Same\nscope: source.same\ncontexts:\n  main:\n    - match: '(?=.)'\n      set: main\n    - match: '.*'\n",
        ] {
            let set = set_of(&[yaml]);
            let syntax = &set.syntaxes()[1];
            ParseState::new(syntax)
                .parse_line("xyz\n", &set)
                .expect("the line parses");
        }
    }

    /// A `first_line_match` that cannot compile refuses its definition at load,
    /// as any other regex does; the first-line lookup compiled it with
    /// `expect` and took the editor down (upstream's #564).
    #[test]
    fn a_first_line_match_that_cannot_compile_is_refused_at_load() {
        let yaml = "%YAML 1.2\n---\nname: Bad\nscope: source.bad\nfirst_line_match: 'x('\ncontexts:\n  main: []\n";
        assert!(SyntaxDefinition::load_from_str(yaml, true, None).is_err());
    }

    /// A child that `extends` a parent loads its regexes unvalidated, waiting
    /// for the parent's variables. One that is refused, or whose regexes still
    /// cannot compile once merged, must not keep a pattern that panics the
    /// first search reaching it (upstream's #564).
    #[test]
    fn an_extends_child_whose_regexes_cannot_compile_parses_without_them() {
        let root = crate::testing::temp_root().join("murci-extends-bad-regex");
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let files = [
            ("Base.sublime-syntax", "%YAML 1.2\n---\nname: Base\nscope: source.base\nversion: 2\nvariables:\n  open: 'a'\ncontexts:\n  main:\n    - match: '{{open}}'\n      push: inner\n  inner:\n    - match: 'b'\n      pop: 1\n"),
            // Merges, then its variable breaks the parent's pattern.
            ("Merged.sublime-syntax", "%YAML 1.2\n---\nname: Merged\nscope: source.merged\nversion: 2\nextends: Base.sublime-syntax\nvariables:\n  open: 'a('\n"),
            // Refused for its version, with a pattern of its own.
            ("Refused.sublime-syntax", "%YAML 1.2\n---\nname: Refused\nscope: source.refused\nextends: Base.sublime-syntax\ncontexts:\n  main:\n    - match: 'x('\n      push: main\n"),
        ];
        for (name, yaml) in files {
            std::fs::write(root.join(name), yaml).unwrap();
        }
        let mut builder = SyntaxSetBuilder::new();
        builder.add_plain_text_syntax();
        builder.add_from_folder(&root, true).expect("the folder loads");
        let set = builder.build();
        for name in ["Merged", "Refused"] {
            let syntax = set
                .syntaxes()
                .iter()
                .find(|one| one.name == name)
                .unwrap_or_else(|| panic!("{name} is in the set"));
            let mut state = ParseState::new(syntax);
            state.parse_line("xa(b\n", &set).expect("the line parses");
        }
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The same definition read both ways: version 1, and version 2.
    ///
    /// Sublime gates its bug fixes behind `version:`, so the difference
    /// between the two readings *is* the behaviour, and a test that pins one
    /// without the other cannot tell "fixed" from "broken the other way".
    /// Every version-2 test below is written this way, on the example out of
    /// Sublime's own documentation for that fix.
    fn both_readings(body: &str) -> (SyntaxSet, SyntaxSet) {
        let one = format!("%YAML 1.2\n---\n{body}");
        let two = format!("%YAML 1.2\n---\nversion: 2\n{body}");
        (set_of(&[&one]), set_of(&[&two]))
    }

    /// The scope stack at the first token to be given `wanted`.
    ///
    /// Which is the question every one of Sublime's examples asks — "the text
    /// `(` should get the scope …" — and it has to be asked at the token,
    /// because the stack at the end of the line is back where it started.
    fn stack_at(set: &SyntaxSet, name: &str, text: &str, wanted: &str) -> String {
        let syntax = set
            .find_syntax_by_name(name)
            .unwrap_or_else(|| panic!("no syntax {name}"));
        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        for line in text.split_inclusive('\n') {
            for op in state.parse_line(line, set).expect("the line parses").ops {
                stack.apply(&op.1).expect("the op applies");
                let here: Vec<String> = stack
                    .as_slice()
                    .iter()
                    .map(|scope| scope.build_string())
                    .collect();
                if here.iter().any(|scope| scope == wanted) {
                    return here.join(" ");
                }
            }
        }
        panic!("nothing was given {wanted} in {text:?}");
    }

    /// The scope stack at every column of a one-line document.
    ///
    /// Which is what `scoped()` in `tools/sublime-oracle/` reads out of ST —
    /// `view.scope_name` at each column of the row, including the one past the
    /// last character — so an answer from ST and an answer from here can be
    /// compared as they stand. An op at column N applies *before* N, which is
    /// what puts a `meta_scope` on the token that triggered its push.
    fn columns(set: &SyntaxSet, name: &str, line: &str) -> Vec<String> {
        let syntax = set
            .find_syntax_by_name(name)
            .unwrap_or_else(|| panic!("no syntax {name}"));
        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        let mut ops = state
            .parse_line(line, set)
            .expect("the line parses")
            .ops
            .into_iter()
            .peekable();
        let text = line.trim_end_matches('\n');
        let mut out = Vec::new();
        for column in 0..=text.len() {
            while ops.peek().is_some_and(|(at, _)| *at <= column) {
                let (_, op) = ops.next().expect("peeked");
                stack.apply(&op).expect("the op applies");
            }
            out.push(
                stack
                    .as_slice()
                    .iter()
                    .map(|scope| scope.build_string())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        out
    }

    /// Two contexts that `set` each other without consuming anything end the
    /// line, unread, at Sublime Text's limit on such actions.
    #[test]
    fn non_consuming_sets_that_answer_each_other_end_the_line() {
        let set = set_of(&[r#"%YAML 1.2
---
name: SetLoop
scope: source.setloop
contexts:
  main:
    - match: (?=test)
      set: first
  first:
    - match: (?=t)
      set: second
    - match: \w+
      scope: word.matched
  second:
    - match: (?=t)
      set: first
    - match: \w+
      scope: word.matched
"#]);
        let seen = scopes(&set, "SetLoop", "test");
        assert!(
            seen.iter().all(|stack| !stack.contains("word.matched")),
            "the rest of the line was read: {seen:?}"
        );
    }

    /// A `push:` of several contexts, popped all the way back at a position
    /// that never moved, terminates.
    ///
    /// The parser's loop guard: a non-consuming push followed by a
    /// non-consuming pop back to where it started would offer the same rule the
    /// same byte forever, so the parser advances a character instead — which is
    /// what ST does. Upstream armed that guard at one depth, `stack.len() + 1`,
    /// so a `push:` of three contexts armed a depth the stack never sat at and
    /// a `pop: 3` walked straight past it. This line hung the parser outright,
    /// with no outer iteration cap and nothing bounding a definition dropped
    /// into `<install>/user/syntaxes/`. Upstream's #691.
    ///
    /// The first test is that it returns at all. The second is ST's own answer:
    /// **it does not hang, and it keeps the frames.** Asked with
    /// `tools/sublime-oracle/probes/PushPopLoop.sublime-syntax` — which is the
    /// definition below, `include_str!`d rather than copied, so ST and this
    /// parser cannot be given different files — every column of `qy` comes out
    ///
    ///     source.pushpoploop meta.outer.ppl meta.middle.ppl meta.inner.ppl
    ///
    /// So the push happens, the `pop: 3` that would land back where the push
    /// started never fires, and the character is given up instead. That is what
    /// this parser does, column for column, and it settles the half of #691 the
    /// arithmetic could not: a definition ST parses is not invalid, so a guard
    /// that refuses to parse it would be wrong — and ours does not refuse, it
    /// suppresses exactly the pop ST suppresses.
    #[test]
    fn a_multi_context_push_that_pops_all_the_way_back_does_not_hang() {
        let set = set_of(&[include_str!(
            "../../tools/sublime-oracle/probes/PushPopLoop.sublime-syntax"
        )]);
        let inside = "source.pushpoploop meta.outer.ppl meta.middle.ppl meta.inner.ppl";
        assert_eq!(
            columns(&set, "PushPopLoop", "qy\n"),
            vec![inside.to_string(); 3],
            "the guard suppressed more, or less, than the pop ST suppresses"
        );
    }

    /// And a pop that lands *below* where the push started is not that loop.
    ///
    /// The other half of the same guard, and the reason it asks where the pop
    /// lands rather than how big it is. Popping past the pre-push depth takes
    /// the context that owned the trigger with it, so nothing can offer the
    /// same byte again and the pop must be allowed through. Haskell's
    /// `immediately-pop2`, the fallback alternative for
    /// `declaration-type-end`, is the real one; upstream stood a
    /// `Pop(1)`-only test in for it.
    #[test]
    fn a_pop_past_where_the_push_started_is_not_a_loop() {
        let set = set_of(&[
            "%YAML 1.2
---
name: PopBelow
scope: source.popbelow
file_extensions: [pbl]
contexts:
  main:
    - match: a
      scope: keyword.a
      push: wrap
  wrap:
    - meta_scope: meta.wrap
    - match: (?=b)
      push: probe
  probe:
    - meta_scope: meta.probe
    - match: (?=b)
      pop: 2
",
        ]);
        let seen = scopes(&set, "PopBelow", "ab\n");
        assert!(
            seen.iter().any(|at| at.contains("meta.probe")),
            "the push has to happen: {seen:?}"
        );
        let last = seen.last().expect("the line produced ops");
        assert!(
            !last.contains("meta.wrap") && !last.contains("meta.probe"),
            "and the `pop: 2` has to be let through — it lands below the depth \
             the push started from, so it is not the loop: {last}"
        );
    }

    /// A `pop: N` out of a context that cleared scopes restores them *before*
    /// it unwinds the frames underneath.
    ///
    /// The atoms a `clear_scopes` took are the ones the frames below pushed, so
    /// while it is in force they are in the clear stack and not on the live
    /// one. Unwinding those frames first pops that many *live* atoms from under
    /// them, and the Restore then puts the cleared ones back on top of the
    /// damage.
    ///
    /// Haskell's string continuation is the real one:
    /// `literal-string-continuation` carries `clear_scopes: 2` over
    /// `literal-string-body`'s two-atom `meta_scope`, and the `"` that ends an
    /// unterminated continuation fires `pop: 2`. That emitted `Pop(1) Pop(2)
    /// Restore` where the live stack had one atom to give — the corpus's last
    /// scope-stack divergence, `pop of 2 with 1 on the stack` — and left the
    /// rest of the line inside `meta.string.haskell`.
    #[test]
    fn a_pop_of_two_restores_what_it_cleared_before_it_unwinds() {
        let set = set_of(&[
            "%YAML 1.2
---
name: PopClearOrder
scope: source.popclearorder
version: 2
file_extensions: [pco]
contexts:
  main:
    - match: '\\\"'
      scope: punctuation.begin
      push: body
    - match: y
      scope: keyword.tail
  body:
    - meta_scope: meta.string string.quoted
    - match: '\\\\'
      scope: punctuation.continuation
      push: cont
  cont:
    - clear_scopes: 2
    - meta_scope: meta.continuation
    - match: '\\\"'
      scope: invalid.illegal
      pop: 2
",
        ]);
        let line = "\"\\\"y\n";
        // The `\"` that gives up on the continuation: inside the continuation's
        // own scope, with the string's two atoms cleared away.
        let at = stack_at(&set, "PopClearOrder", line, "invalid.illegal");
        assert_eq!(
            at, "source.popclearorder meta.continuation invalid.illegal",
            "the clear is still in force over the token that pops out of it"
        );
        // And after `pop: 2` the line is back at the top, with the cleared
        // atoms neither lost nor left standing.
        let after = stack_at(&set, "PopClearOrder", line, "keyword.tail");
        assert_eq!(
            after, "source.popclearorder keyword.tail",
            "the Restore has to happen before the frames it is about are \
             unwound, or the pop runs off the live stack and puts the string \
             back on top of what is left"
        );
    }

    /// A branch point an embed's escape left standing is still there to fail to.
    ///
    /// `exec_escape` drops the branch points the escape has popped away, and
    /// asked that as `stack_depth <= stack.len()`. But `stack_depth` is
    /// snapshotted *before* a `pop: N + branch:` does its pop, so for `N >= 2`
    /// the alternative's frame sits below `stack_depth` and that test throws
    /// away a branch point whose alternative is still on the stack. The `fail:`
    /// naming it then silently does nothing, which looks like a definition that
    /// forgot to fail rather than a parser that stopped listening.
    ///
    /// Here the branch's `pop: 3` lands its alternative exactly on the depth
    /// the embed started at, so the escape pops nothing at all and still used
    /// to prune it. Upstream's #692, second half; the same failure as change 4
    /// and the same predicate class as #660.
    #[test]
    fn an_escape_that_pops_nothing_keeps_the_branch_point_under_it() {
        let set = set_of(&[
            "%YAML 1.2
---
name: EscapePrune
scope: source.escapeprune
file_extensions: [epr]
contexts:
  main:
    - match: a
      scope: keyword.a
      push: holder
  holder:
    - meta_scope: meta.holder
    - match: E
      scope: keyword.embed
      embed: guest
      escape: Q
  guest:
    - meta_scope: meta.guest
    - match: (?=b)
      branch_point: BP
      branch: [alt-one, alt-two]
      pop: 3
  alt-one:
    - meta_scope: meta.alt-one
    - match: b
      scope: keyword.b-one
    - match: F
      fail: BP
  alt-two:
    - meta_scope: meta.alt-two
    - match: b
      scope: keyword.b-two
    - match: F
      scope: keyword.no-fail
",
        ]);
        let seen = scopes(&set, "EscapePrune", "aEbQF\n");
        assert!(
            seen.iter().any(|at| at.contains("keyword.b-two")),
            "the `fail: BP` after the escape has to reach the branch point and \
             swap in the second alternative; pruned, it does nothing and the \
             line stays on the first: {seen:?}"
        );
    }

    /// An `escape` ends the text the embedded syntax can see, not just where
    /// its match may land.
    ///
    /// Bash is the file. Inside `` ` … ` `` the whole shell is embedded with
    /// `escape: '\`'`, and `done` is `done{{cmd_break}}` where `cmd_break` is
    /// `(?!{{cmd_char}})` — a backtick is not one of Bash's metacharacters, so
    /// with the backtick still visible that lookahead fails and
    /// `` `…; done` `` read `done` as a command name. ST scopes it
    /// `keyword.control.loop.end.shell`, and does so for `` `done` `` with no
    /// loop around it at all, so it is the cut and not the loop
    /// (`tools/sublime-oracle`, the `shellscript` probe, `bash_bare`).
    ///
    /// Oniguruma's search range bounds where a match may *start and end*; a
    /// lookahead reads past it. So the search has to be over the line cut at
    /// the escape.
    #[test]
    fn an_escape_ends_the_line_the_embedded_syntax_reads() {
        let set = set_of(&[
            "%YAML 1.2
---
name: EscapeCuts
scope: source.escapecuts
file_extensions: [ecut]
contexts:
  main:
    - match: '`'
      scope: punctuation.begin
      embed: inner
      embed_scope: meta.interp
      escape: '`'
      escape_captures:
        0: punctuation.end
  inner:
    - match: 'done(?![^\\s()|&<>;])'
      scope: keyword.end
    - match: '[A-Za-z]+'
      scope: variable.other
",
        ]);
        let at = stack_at(&set, "EscapeCuts", "`done`\n", "keyword.end");
        assert!(
            at.contains("meta.interp keyword.end"),
            "the word before the escape has to be read against a line that ends \
             at the escape, so its lookahead does not see the escape itself: {at}"
        );
    }

    /// A multi-context `set:` whose `clear_scopes` sits on a later target
    /// clears *before* the trigger token, not after it.
    ///
    /// Reduced from Zsh's `redirection-input`, which fires `(\d*)(<)` with a
    /// five-context `set:` whose second target carries
    /// `clear_scopes: 1  # clear string.unquoted` — the atom the *first*
    /// target's `meta_scope` pushes a moment earlier in the same phase. ST
    /// scopes that column
    /// `meta.string.glob.shell meta.range.shell.zsh
    /// punctuation.definition.range.begin.shell.zsh`, with no `string`, asked
    /// directly (`tools/sublime-oracle`, the `shellscript` probe).
    ///
    /// Before `early_set_clear` every multi-context `set:` deferred its Clear
    /// to the non-initial phase, so the trigger column kept the atom and the
    /// column after it lost it — the whole of Zsh's last ten corpus failures.
    #[test]
    fn a_multi_context_set_clears_before_the_trigger_when_it_can() {
        let set = set_of(&[
            "%YAML 1.2
---
name: EarlySetClear
scope: source.earlysetclear
version: 2
file_extensions: [esc]
contexts:
  main:
    - match: a
      scope: keyword.start
      push: trigger
  trigger:
    - match: '<'
      scope: punctuation.begin
      set: [outer, ranged, inner]
  outer:
    - meta_scope: meta.glob string.unquoted
    - match: b
      scope: keyword.tail
    - match: $
      pop: 1
  ranged:
    - clear_scopes: 1
    - meta_content_scope: meta.range
    - match: '>'
      scope: punctuation.end
      pop: 1
  inner:
    - match: '[0-9]+'
      scope: constant.numeric
      pop: 1
",
        ]);
        let at = stack_at(&set, "EarlySetClear", "a<5>\n", "punctuation.begin");
        assert!(
            !at.contains("string.unquoted"),
            "the second target's `clear_scopes: 1` must eat the first target's \
             `string.unquoted` before the trigger token: {at}"
        );
        assert!(
            at.contains("meta.glob punctuation.begin"),
            "and only that one atom — the rest of the first target's meta_scope \
             is what the trigger still sits under: {at}"
        );
        // And the clear stack balances: what was cleared comes back exactly
        // once, when the context carrying the clear pops.
        let after = stack_at(&set, "EarlySetClear", "a<5>b\n", "keyword.tail");
        assert_eq!(
            after, "source.earlysetclear meta.glob string.unquoted keyword.tail",
            "the Restore puts the cleared atom back where it was, once"
        );
    }

    /// And a `clear_scopes` that is for a `meta_content_scope` still waits.
    ///
    /// The other half of `early_set_clear`, and why it is a condition rather
    /// than "always emit it early". Makefile's
    /// `set: [value-to-be-defined, eat-whitespace-then-pop]` puts the
    /// `clear_scopes: 1` on the *last* target, and what it is there to eat is
    /// the first target's `meta_content_scope` — which a `set`'s initial phase
    /// has not pushed, because a `meta_content_scope` applies only after the
    /// trigger text. Emitting that Clear early would take an atom from the
    /// frame below instead.
    #[test]
    fn a_set_whose_clear_is_for_a_meta_content_scope_still_waits() {
        let set = set_of(&[
            "%YAML 1.2
---
name: LateSetClear
scope: source.latesetclear
version: 2
file_extensions: [lsc]
contexts:
  main:
    - meta_scope: meta.outer
    - match: '='
      scope: keyword.assign
      push: trigger
  trigger:
    - match: ':'
      scope: keyword.colon
      set: [value, eat-space]
  value:
    - meta_content_scope: meta.string
    - match: $
      pop: 1
  eat-space:
    - clear_scopes: 1
    - match: '[ ]*'
      pop: 1
",
        ]);
        let at = stack_at(&set, "LateSetClear", "=: hi\n", "keyword.colon");
        assert!(
            at.contains("meta.outer"),
            "the deferred Clear is for `value`'s meta_content_scope, never for \
             the enclosing meta_scope the trigger sits under: {at}"
        );
    }

    /// A `set` whose target clears scopes clears them — the third of the six
    /// things version 2 corrects.
    ///
    /// Sublime's own example, verbatim from the documentation, and its own
    /// verdict on it: the `(` "should get the scope `meta.function.params
    /// punctuation.section.group.begin`. Instead it gets the incorrect scope
    /// `meta.function meta.function.params punctuation.section.group.begin`."
    /// `clear_scopes: 1` on the target should have taken `meta.function` off,
    /// and in version 1 it does not.
    #[test]
    fn version_two_clears_scopes_when_a_set_targets_a_context_that_asks() {
        let (one, two) = both_readings(
            "name: Setter
scope: source.lang
file_extensions: [setter]
contexts:
  main:
    - match: \\bdef\\b
      scope: keyword
      push:
        - function
        - function-name
  function:
    - meta_scope: meta.function
  function-name:
    - match: '[a-zA-Z0-9_]+'
      scope: variable.function
    - match: \\(
      scope: punctuation.section.group.begin
      set: function-params
  function-params:
    - meta_scope: meta.function.params
    - clear_scopes: 1
    - match: \\)
      scope: punctuation.section.group.end
      pop: 2
",
        );
        let at = |set: &SyntaxSet| {
            stack_at(set, "Setter", "def abc()\n", "punctuation.section.group.begin")
        };
        assert!(
            at(&one).contains("meta.function "),
            "version 1 is meant to keep the scope the clear should have taken: {}",
            at(&one)
        );
        assert!(
            !at(&two).contains("meta.function "),
            "the target's clear_scopes was not applied: {}",
            at(&two)
        );
        assert!(
            at(&two).contains("meta.function.params punctuation.section.group.begin"),
            "and what the target does add has to still be there: {}",
            at(&two)
        );
    }

    /// A `set` does not give the matched text the `meta_content_scope` of the
    /// context it is leaving — the second of the six.
    ///
    /// Sublime's example and its verdict: `(` "should get the scope
    /// `meta.function.params punctuation.section.group.begin`. Instead it gets
    /// the incorrect scope `meta.function meta.function.params
    /// punctuation.section.group.begin`." A `set` is a pop and a push, and a
    /// `pop` does not do this — the inconsistency is the bug.
    ///
    /// The context's `meta_scope` is a different thing and stays: a `pop`
    /// keeps that on the text it matched, so a `set` does too.
    #[test]
    fn version_two_does_not_give_a_set_the_scope_of_the_context_it_leaves() {
        let (one, two) = both_readings(
            "name: Setter
scope: source.lang
file_extensions: [setter]
contexts:
  main:
    - match: '(?=[a-zA-Z0-9_])'
      push: function
  function:
    - meta_content_scope: meta.function
    - match: '[a-zA-Z0-9_]+'
      scope: variable.function
    - match: \\(
      scope: punctuation.section.group.begin
      set: function-params
  function-params:
    - meta_scope: meta.function.params
    - match: \\)
      scope: punctuation.section.group.end
      pop: true
",
        );
        let at = |set: &SyntaxSet| {
            stack_at(set, "Setter", "abc()\n", "punctuation.section.group.begin")
        };
        assert!(
            at(&one).contains("meta.function meta.function.params"),
            "version 1 is meant to carry the scope of the context being left: {}",
            at(&one)
        );
        assert_eq!(
            at(&two),
            "source.lang meta.function.params punctuation.section.group.begin",
            "the scope of the context the set left is still on the matched text"
        );
    }

    /// Pushing two contexts that both clear scopes clears their sum at version
    /// 1 and once each at version 2 — the fifth of the six.
    ///
    /// Sublime's example and its verdict: "The `clear_scopes` values of all
    /// target contexts are added up and applied before applying the
    /// `meta_scope` and `meta_content_scope` of any targets. Thus, the text
    /// `abc` will be scoped `meta.ctx2 meta.ctx3 identifier`, instead of the
    /// correct scope `source.lang meta.ctx3 identifier`."
    ///
    /// **This test used to say the opposite, and was wrong.** It read that
    /// paragraph as a bug worth not having, asserted that both readings give
    /// version 2's answer, and argued that gating it would be "writing a bug
    /// into the parser". But the version *is* the definition saying which
    /// answer it was written against: 164 definitions in the set declare
    /// version 1, and handing them version 2's scopes colours them by rules
    /// their author never saw. `vendor/syntect` gates it now — `FORK.md`
    /// change 31, `summed_push_clear` — and this says so.
    ///
    /// **Both phases, because they disagree and ST 4206 says so.** The trigger
    /// token sees the sum; the column *after* it sees version 2's interleaving,
    /// which is the half that a reading of the paragraph alone gets wrong
    /// (`tools/sublime-oracle/probes/VerMultiClearV1.sublime-syntax`, the
    /// `multiclear_v1` job). Getting only the first half right would leave
    /// every line after the push inside a scope the file had cleared.
    #[test]
    fn a_version_1_push_of_several_contexts_clears_their_sum() {
        let (one, two) = both_readings(
            "name: Clearer
scope: source.lang
file_extensions: [clearer]
contexts:
  main:
    - meta_content_scope: meta.main
    - match: '[a-zA-Z0-9]+\\b'
      scope: identifier
      push:
        - context2
        - context3
  context2:
    - meta_scope: meta.ctx2
    - clear_scopes: 1
  context3:
    - meta_scope: meta.ctx3
    - clear_scopes: 1
    - match: \\n
      pop: true
",
        );
        let at = |set: &SyntaxSet| columns(set, "Clearer", "abc 1\n");
        assert_eq!(
            at(&one)[0],
            "meta.ctx2 meta.ctx3 identifier",
            "the two clears were not added up and applied before either meta scope"
        );
        assert_eq!(
            at(&one)[3],
            "source.lang meta.ctx3",
            "the summed clear outlived the token it belongs to"
        );
        assert_eq!(
            at(&two)[0],
            "source.lang meta.ctx3 identifier",
            "version 2 has to come out the way Sublime says"
        );
        assert_eq!(at(&two)[3], "source.lang meta.ctx3");
    }

    /// A version 1 capture that goes backwards gets no scope — the sixth of
    /// the six.
    ///
    /// The one the notes on this missed for months: the documentation lists
    /// *six* corrections under version 2, not five. Sublime's example is
    /// `(?:(x)|(y))+` over `yx`, where group 1 matches text that comes *after*
    /// group 2's.
    ///
    /// **The documentation states the result the wrong way round**, which is
    /// why this is asked of the application and not read: the text says the `x`
    /// loses its scope, and ST 4206 drops the `y` and keeps the `x`
    /// (`tools/sublime-oracle/probes/VerCaptureOrderV1.sublime-syntax`, the
    /// `captures_v1` job). So the rule is not about the group's number: the
    /// groups are read in capture-index order and one that *begins* behind the
    /// last applied group is skipped. Against that group's **end** instead,
    /// `((a)b)` would lose its inner capture — most captures in most
    /// definitions — and ST keeps it. `FORK.md` change 30 is the write-up and
    /// `vendor/syntect`'s own
    /// `version_1_capture_that_goes_backwards_gets_no_scope` is the wider test,
    /// including the nesting case and the three-group one.
    ///
    /// This test used to assert that both readings scope both groups, on the
    /// argument that `syntect` sorts the ops by where they landed and so never
    /// had the bug. A version 1 definition is not asking for version 2's
    /// answer, and there are 164 of them in the set.
    #[test]
    fn a_version_1_capture_that_goes_backwards_gets_no_scope() {
        let (one, two) = both_readings(
            "name: Captures
scope: source.lang
file_extensions: [captures]
contexts:
  main:
    - match: '(?:(x)|(y))+'
      captures:
        1: identifier.x
        2: identifier.y
",
        );
        // Every stack the line passes through, so "nobody was given this" is an
        // answer rather than a panic.
        let scoped = |set: &SyntaxSet, wanted: &str| {
            scopes(set, "Captures", "yx\n")
                .iter()
                .any(|stack| stack.split(' ').any(|scope| scope == wanted))
        };
        assert!(
            scoped(&one, "identifier.x"),
            "version 1: the group that moved forward lost its scope"
        );
        assert!(
            !scoped(&one, "identifier.y"),
            "version 1: the group that begins behind the cursor was still scoped"
        );
        assert!(
            scoped(&two, "identifier.x") && scoped(&two, "identifier.y"),
            "version 2 applies both of them"
        );
    }

    /// The text an embed's `escape` matches is outside the context that holds
    /// it at version 1, and inside it at version 2 — the fourth of the six.
    ///
    /// Sublime's example and its verdict: the second `'` "should get the scope
    /// `meta.group meta.content punctuation.end`. Instead it gets the incorrect
    /// scope `punctuation.end`." The escape is the way *out* of the embedded
    /// syntax, so it belongs to the context that set the embed up, and version
    /// 1 scopes it as if it belonged to nothing.
    ///
    /// **And only the token.** ST 4206 agrees with the sentence at both
    /// versions and adds the part it does not say: the column *after* the
    /// escape is back inside both scopes
    /// (`tools/sublime-oracle/probes/VerEscapeV1.sublime-syntax`, the
    /// `escape_v1` and `escape_v2` jobs). That is what makes it a pop and a
    /// re-push around the token rather than the context ending early — the
    /// shape a `set:`'s meta scopes already have around their trigger.
    /// `FORK.md` change 32.
    ///
    /// Like the two above, this used to assert that both readings keep the
    /// scopes, on the argument that `syntect` builds the escape as a
    /// `with_prototype` and never had the bug. What a version 1 definition
    /// wants is version 1's answer.
    #[test]
    fn a_version_1_embeds_escape_is_outside_the_context_that_holds_it() {
        let (one, two) = both_readings(
            "name: Escaper
scope: source.lang
file_extensions: [escaper]
contexts:
  main:
    - match: '(?=.)'
      push: context1
  context1:
    - meta_scope: meta.group
    - meta_content_scope: meta.content
    - match: \\'
      scope: punctuation.begin
      embed: embed
      escape: \\'
      escape_captures:
        0: punctuation.end
  embed:
    - match: '[a-z]+'
      scope: word
",
        );
        let at = |set: &SyntaxSet| columns(set, "Escaper", "'abc'\n");
        assert_eq!(
            at(&one)[4],
            "source.lang punctuation.end",
            "version 1: the escape kept the scopes of the context holding the embed"
        );
        assert_eq!(
            at(&one)[5],
            "source.lang meta.group meta.content",
            "the context the embed fired from did not end at its escape"
        );
        assert_eq!(
            at(&two)[4],
            "source.lang meta.group meta.content punctuation.end",
            "version 2: the escape belongs to the context that set the embed up"
        );
        assert_eq!(
            at(&one)[0],
            at(&two)[0],
            "and the opening quote is the same at both"
        );
    }

    /// An `embed_scope` replaces the embedded syntax's own scope rather than
    /// stacking with it — the first of the six.
    ///
    /// Sublime's example and its verdict: `abc` "will get the scope
    /// `source.other.embedded source.other identifier` in version 1 syntaxes.
    /// In version 2 syntaxes, it will get `source.other.embedded identifier`."
    ///
    /// This one *removes* information: inside a `<script>` tag, `source.js`
    /// stops being on the stack. Everything downstream of the scopes was
    /// checked before it went in — `language-tool.json`'s `scopes` and
    /// `skip_scopes`, and `color_scopes` in `editor.json` — since a rule
    /// written against a scope that is no longer there stops matching quietly.
    #[test]
    fn version_two_lets_an_embed_scope_replace_the_embedded_syntaxs_own() {
        let other = "%YAML 1.2\n---\nname: Other\nscope: source.other\nfile_extensions: [other]\ncontexts:\n  main:\n    - match: '[a-zA-Z0-9_]+'\n      scope: identifier\n";
        let host = |version: &str| {
            format!(
                "%YAML 1.2\n---\n{version}name: Host
scope: source.lang
file_extensions: [host]
contexts:
  main:
    - match: \\(
      scope: punctuation.section.group.begin
      embed: 'scope:source.other'
      embed_scope: source.other.embedded
      escape: \\)
      escape_captures:
        0: punctuation.section.group.end
"
            )
        };
        let one = set_of(&[&host(""), other]);
        let two = set_of(&[&host("version: 2\n"), other]);

        assert_eq!(
            stack_at(&one, "Host", "(abc)\n", "identifier"),
            "source.lang source.other.embedded source.other identifier",
            "version 1 is meant to stack the embedded syntax's own scope too"
        );
        assert_eq!(
            stack_at(&two, "Host", "(abc)\n", "identifier"),
            "source.lang source.other.embedded identifier",
            "the embedded syntax's own scope is still stacking under version 2"
        );
    }

    /// A definition that reads a word two ways, and abandons the first when it
    /// turns out to be wrong. The shape CSS uses to tell a property from a
    /// selector, in twenty lines.
    const BRANCHY: &str = r#"%YAML 1.2
---
name: Branchy
scope: source.branchy
file_extensions: [branchy]
contexts:
  main:
    - match: '(?=\w)'
      branch_point: choice
      branch: [as_first, as_second]
    - match: '\s+'
      scope: whitespace.branchy
  as_first:
    - match: 'yes'
      scope: first.taken
      pop: true
    - match: '(?=\w)'
      fail: choice
  as_second:
    - match: '\w+'
      scope: second.taken
      pop: true
"#;

    /// The two readings, for the definition above: the shape the edge cases
    /// below are edges of.
    #[test]
    fn a_branch_takes_the_reading_that_does_not_fail() {
        let set = set_of(&[BRANCHY]);
        assert!(
            scopes(&set, "Branchy", "yes\n").iter().any(|s| s.contains("first.taken")),
            "the first reading was not taken for the word it is for"
        );
        assert!(
            scopes(&set, "Branchy", "no\n").iter().any(|s| s.contains("second.taken")),
            "the fail did not reach the second reading"
        );
    }

    /// When every reading has been tried, the line still finishes.
    ///
    /// What happens *then* is upstream's business and has moved: this fork used
    /// to leave the last reading standing, and upstream unwinds the state the
    /// branch point was opened with. Both are defensible readings of a case
    /// Sublime's documentation does not settle, and upstream has an open pull
    /// request arguing a third (#664). So the assertion here is the one that
    /// holds under any of them and is the one that actually matters: the parser
    /// comes out the other side, having consumed the line, with a stack it can
    /// carry to the next one. A definition whose readings run out must not
    /// hang, panic, or stop mid-line.
    ///
    /// Which reading is *right* is measured by `make conformance` against
    /// upstream's own corpus, not by a definition written here to pin it.
    #[test]
    fn a_branch_whose_readings_run_out_still_finishes_the_line() {
        let set = set_of(&[r#"%YAML 1.2
---
name: Exhausted
scope: source.exhausted
file_extensions: [exhausted]
contexts:
  main:
    - match: '(?=\w)'
      branch_point: choice
      branch: [first, second]
    - match: '\s+'
      scope: whitespace.exhausted
  first:
    - match: '(?=\w)'
      fail: choice
  second:
    - match: '(?=\w)'
      fail: choice
    - match: '\w+'
      scope: second.reached
      pop: true
"#]);
        let seen = scopes(&set, "Exhausted", "word\n");
        assert!(
            !seen.is_empty(),
            "a branch whose readings ran out produced nothing at all"
        );
        assert!(
            seen.iter().all(|s| s.starts_with("source.exhausted")),
            "the stack was left somewhere the syntax does not own: {seen:?}"
        );
    }

    /// And when they run out, the position goes back to the context the
    /// branch was taken from, not to the character after the lookahead.
    ///
    /// This is what `a_branch_whose_readings_run_out_still_finishes_the_line`
    /// deliberately does not say: it asserts only what holds whichever way the
    /// cursor moves, because the parser used to step one character past the
    /// zero-width match to keep the same `(?=…)` from firing again. That step
    /// lands *inside* the token the parent context was about to match, and the
    /// rules that then fire are the ones that should never have seen it — the
    /// real files are Java's `package` matching inside `$package` and `class`
    /// inside `Foo.class`.
    ///
    /// Here `$name` is that shape with nothing else in it: the branch point's
    /// `(?=[\w$])` matches at the `$`, both readings fail on it, and the rule
    /// below the branch is the one that knows what a `$name` is. Reached, it
    /// scopes the whole token; stepped over, the `$` is lost and every later
    /// position re-enters the same exhausted branch, so the line comes out
    /// with no scope at all. See `skipped_branches` in the fork.
    #[test]
    fn a_branch_that_runs_out_hands_the_position_back_to_the_context() {
        let set = set_of(&[r#"%YAML 1.2
---
name: Fallthrough
scope: source.fallthrough
file_extensions: [fallthrough]
contexts:
  main:
    - match: '(?=[\w$])'
      branch_point: declaration
      branch: [as-class, as-enum]
    - match: '\$\w+'
      scope: variable.other.fallthrough
    - match: '\w+'
      scope: keyword.other.fallthrough
  as-class:
    - match: 'class\b'
      scope: entity.name.class.fallthrough
      pop: true
    - match: '(?=\S)'
      fail: declaration
  as-enum:
    - match: 'enum\b'
      scope: entity.name.enum.fallthrough
      pop: true
    - match: '(?=\S)'
      fail: declaration
"#]);
        assert!(
            scopes(&set, "Fallthrough", "$name\n")
                .iter()
                .any(|s| s.contains("variable.other.fallthrough")),
            "the rule below the exhausted branch never saw the token it is for"
        );
        // And the branch itself still works when a reading does match, which
        // is what says the skip is for one position and not for the line.
        assert!(
            scopes(&set, "Fallthrough", "class\n")
                .iter()
                .any(|s| s.contains("entity.name.class.fallthrough")),
            "suppressing the exhausted branch suppressed a branch that resolves"
        );
    }

    /// And when they run out on a *later* line, the position goes back the
    /// same way — not one character past the lookahead.
    ///
    /// The line above is the same rule for a branch that runs out where it
    /// started. This is the other half: the branch point is on the line before,
    /// so the line it was opened on has already been handed to the caller and
    /// the fall-through has to happen inside the replay that corrects it. That
    /// replay resumed one character past the branch match, which is upstream's
    /// step and which `skipped_branches` stopped doing everywhere else, so the
    /// first character of the token was simply never matched by anything.
    ///
    /// Java's `package apple dot` is the file: `dot` opens a declaration whose
    /// branch runs out two lines later, and the whole word came back with no
    /// scope at all where Sublime gives it `variable.other.java`.
    #[test]
    fn a_branch_that_runs_out_on_a_later_line_hands_the_position_back_too() {
        let set = set_of(&[r#"%YAML 1.2
---
name: LateFallthrough
scope: source.late
file_extensions: [late]
contexts:
  main:
    - match: '(?=\w)'
      branch_point: declaration
      branch: [as-declaration]
    - match: '\w+'
      scope: variable.other.late
  as-declaration:
    - meta_scope: meta.declaration.late
    - match: '\w+'
      scope: entity.name.late
      set: as-declaration-body
  as-declaration-body:
    # The declaration only continues if the next line has something on it.
    - match: '^(?=\s*$)'
      fail: declaration
    - match: '\S+'
      scope: entity.other.late
"#]);
        let final_ops = corrected(&set, "LateFallthrough", "word\n\n");
        let first: Vec<String> = final_ops[0]
            .iter()
            .map(|(at, op)| format!("{at}:{op:?}"))
            .collect();
        assert!(
            first.iter().any(|one| one.starts_with("0:Push(<variable.other.late")),
            "the rule below the exhausted branch did not see the token from its first character: {first:?}"
        );
    }

    /// The final ops of each line, corrections applied — what the file comes
    /// out as, rather than what each line looked like on the way past.
    ///
    /// The same two passes `crate::syntax::conformance` makes, for a test that
    /// is about a cross-line `fail`: every correction names the line it
    /// replaces, so it is placed rather than counted off the end.
    fn corrected(
        set: &SyntaxSet,
        name: &str,
        text: &str,
    ) -> Vec<Vec<(usize, syntect::parsing::ScopeStackOp)>> {
        let syntax = set
            .find_syntax_by_name(name)
            .unwrap_or_else(|| panic!("no syntax {name}"));
        let mut state = ParseState::new(syntax);
        let mut per_line = Vec::new();
        for line in text.split_inclusive('\n') {
            let parsed = state.parse_line(line, set).expect("the line parses");
            for (at, corrections) in parsed.replayed {
                if let Some(slot) = at.checked_sub(1).and_then(|i| per_line.get_mut(i)) {
                    *slot = corrections;
                }
            }
            per_line.push(parsed.ops);
        }
        per_line
    }

    /// A definition in the shape of Markdown's link reference definition: two
    /// nested continuations, each a branch that runs out on the blank line.
    const LINK_DEF: &str = r#"%YAML 1.2
---
name: LinkDef
scope: source.linkdef
file_extensions: [linkdef]
contexts:
  main:
    - match: '\['
      scope: punctuation.definition.linkdef
      push: [def-meta, def-attr, def-title]
    - match: '\w+'
      scope: meta.paragraph.linkdef
  def-meta:
    - meta_include_prototype: false
    - meta_scope: meta.def.linkdef
    - include: immediately-pop
  def-attr:
    - match: $
      branch_point: attr-continuation
      branch: [attr-continuation, immediately-pop2]
  attr-continuation:
    - meta_include_prototype: false
    - match: '^(?!\s*\{)'
      fail: attr-continuation
    - match: ^
      pop: 1
  def-title:
    - match: '\('
      scope: punctuation.definition.string.begin.linkdef
      set: title-body
    - match: '(?=\S)'
      pop: 1
  title-body:
    - meta_scope: string.quoted.linkdef
    - match: '\)'
      pop: 1
    - match: $\n?
      branch_point: title-continuation
      branch: [title-continuation, title-termination]
  title-continuation:
    - meta_include_prototype: false
    - match: '^\s*$'
      fail: title-continuation
    - match: ^
      pop: 1
  title-termination:
    - meta_include_prototype: false
    - meta_scope: invalid.illegal.linkdef
    - include: immediately-pop2
  immediately-pop:
    - match: ''
      pop: 1
  immediately-pop2:
    - match: ''
      pop: 2
"#;

    /// A blank line that ends a construct is still inside it.
    ///
    /// Two branch points chained: the title's runs out on the blank line and
    /// pops out of the title, which puts the attribute context on top, whose
    /// own `- match: $` then runs out on the same blank line and pops the
    /// definition. Both of those unwindings used to land *before* the blank
    /// line's only character, so the line came out at the root — where ST keeps
    /// the definition and ends it at the paragraph below.
    ///
    /// Two things had to be true. The chained branch point must not be created
    /// at the end of a *replayed* line, because the outer parse then exhausts it
    /// against the next line's baseline; and the rewind at column 0 of an empty
    /// line goes to the end of that line, so a `- match: '' pop: N` alternative
    /// emits past the newline rather than over it.
    ///
    /// `syntax_test_markdown.md:3294` is the file and it was the last failing
    /// assertion in the corpus. ST's own columns for it are on record —
    /// `tools/sublime-oracle/probes/markdown_link_def.probe` — and this is
    /// their shape with nothing else in it.
    #[test]
    fn a_blank_line_that_ends_a_construct_is_still_inside_it() {
        let set = set_of(&[LINK_DEF]);
        let per_line = corrected(&set, "LinkDef", "[ (title\nblah\n\ntext\n");
        let mut stack = ScopeStack::new();
        let here = |stack: &ScopeStack| {
            stack
                .as_slice()
                .iter()
                .map(|s| s.build_string())
                .collect::<Vec<_>>()
                .join(" ")
        };
        for line in &per_line[..2] {
            for (_, op) in line {
                stack.apply(op).expect("the op applies");
            }
        }
        // Column 0 of the blank line: everything the parser says happens *at*
        // that character, and no more.
        for (at, op) in &per_line[2] {
            if *at > 0 {
                break;
            }
            stack.apply(op).expect("the op applies");
        }
        assert!(
            here(&stack).contains("meta.def.linkdef"),
            "the definition ended before the blank line it ends on: {}",
            here(&stack)
        );
        // And it does end: the paragraph below is outside it.
        for (_, op) in per_line[2].iter().skip_while(|(at, _)| *at == 0) {
            stack.apply(op).expect("the op applies");
        }
        for (_, op) in &per_line[3] {
            stack.apply(op).expect("the op applies");
            if here(&stack).contains("meta.paragraph.linkdef") {
                assert!(
                    !here(&stack).contains("meta.def.linkdef"),
                    "the definition outlived the blank line: {}",
                    here(&stack)
                );
                return;
            }
        }
        panic!("the paragraph after the definition was never reached");
    }

    /// An empty component of a scope name is not an atom, wherever it sits.
    ///
    /// Upstream drops the trailing ones and interns the rest, so
    /// `meta.annotation..identifier.java` came out three atoms deep with an atom
    /// named `""` in the middle, and could not match the scope it names.
    ///
    /// **Asked of ST rather than argued** — this was written off as a typo in
    /// upstream's corpus first, and it is not.
    /// `tools/sublime-oracle/probes/double_dot_*.probe` are four assertions on
    /// one token scoped `keyword.foo.bar`: the doubled dot in the middle, one at
    /// the front and one at the end all pass, and `keyword..zzz.bar` fails with
    /// "scope does not match", which is what says the selector is being
    /// evaluated rather than waved through.
    ///
    /// Nine assertions on `syntax_test_java.java:10197`, and the last thing
    /// between Java and zero.
    #[test]
    fn an_empty_component_of_a_scope_name_is_not_an_atom() {
        use syntect::parsing::Scope;
        let plain = Scope::new("keyword.foo.bar").expect("the scope parses");
        for spelling in [
            "keyword..foo.bar",
            ".keyword.foo.bar",
            "keyword.foo.bar..",
            ".keyword..foo..bar.",
        ] {
            assert_eq!(
                Scope::new(spelling).expect("the scope parses"),
                plain,
                "{spelling} is a different scope from keyword.foo.bar"
            );
        }
        assert_ne!(
            Scope::new("keyword..zzz.bar").expect("the scope parses"),
            plain,
            "dropping the empty components dropped the difference too"
        );
    }

    /// A definition in the shape of Java's qualified annotation: a branch whose
    /// second reading fires `pop: 2` and branches again.
    ///
    /// `@a . b` is an annotation whose *name* is a path, and the rule that
    /// recognises the last segment leaves both the path context and the
    /// annotation context in one action. Everything after it on the line is
    /// outside them.
    const POP_BRANCH: &str = r#"%YAML 1.2
---
name: PopBranch
scope: source.popbranch
file_extensions: [popbranch]
contexts:
  main:
    - match: '@'
      scope: punctuation.definition.annotation.popbranch
      push: qualified
    - match: '\w+'
      scope: entity.other.popbranch
  qualified:
    - meta_scope: meta.annotation.popbranch meta.path.popbranch
    - match: ''
      branch_point: qualified
      branch: [qualified-path, qualified-name]
  qualified-path:
    - match: '\w+'
      scope: variable.namespace.popbranch
      set: qualified-accessor
    - match: ''
      pop: 2
  qualified-accessor:
    - match: '\.'
      scope: punctuation.accessor.dot.popbranch
      pop: 1
    - match: '(?=\S)'
      fail: qualified
  qualified-name:
    - match: '\w+'
      scope: meta.annotation.popbranch meta.path.popbranch variable.annotation.popbranch
      pop: 2
      branch_point: parameters
      branch: [parameters, immediately-pop]
  parameters:
    - meta_content_scope: meta.annotation.popbranch
    - match: '\('
      scope: punctuation.section.group.begin.popbranch
      set: parameters-body
    - match: '(?=\S)'
      fail: parameters
  parameters-body:
    - match: '\)'
      scope: punctuation.section.group.end.popbranch
      pop: 1
  immediately-pop:
    - match: ''
      pop: 1
"#;

    /// A `pop: N + branch:` takes the frames it names off, and takes them off
    /// again when a `fail` swaps the alternative.
    ///
    /// The count is a lookahead — the trigger does not receive the `meta_scope`
    /// of what is being popped — and change 7 is what makes the synthetic a
    /// `Push` carrying the count rather than a `Set`. This is the half that was
    /// missing: a same-line `fail` truncates `ops` back to *before* the trigger
    /// and re-emits the trigger by hand, and the unwinding was not among what
    /// it re-emitted. So the parser's own stack had unwound and the ops it
    /// handed out had not, and the two disagreed by exactly the popped frames'
    /// meta scopes — for the rest of the file.
    ///
    /// `class ExtendsTest extends @NonNull … @a … Foo {}` in
    /// `syntax_test_java.java` is the line. Everything below it was measured
    /// inside a `meta.class.extends.java meta.path.java` that never came off:
    /// 2,875 of Java's 2,977 failing assertions were downstream of that one.
    #[test]
    fn a_pop_n_branch_unwinds_what_it_names_on_the_retry_as_well() {
        let set = set_of(&[POP_BRANCH]);
        // `b` is the last segment of the annotation's path, so the annotation
        // and the path both end at it: what follows is the parent's again.
        assert_eq!(
            stack_at(&set, "PopBranch", "@b tail\n", "variable.annotation.popbranch"),
            "source.popbranch meta.annotation.popbranch meta.path.popbranch variable.annotation.popbranch",
            "the trigger of the `pop: 2` saw the frames it was unwinding"
        );
        assert_eq!(
            stack_at(&set, "PopBranch", "@b tail\n", "entity.other.popbranch"),
            "source.popbranch entity.other.popbranch",
            "the annotation outlived the rule that popped it"
        );
        // The same through the accessor's `fail`, which is the path the real
        // definition takes: `@a . b` reaches `qualified-name` only on the retry.
        assert_eq!(
            stack_at(&set, "PopBranch", "@a . b tail\n", "entity.other.popbranch"),
            "source.popbranch entity.other.popbranch",
            "the rewind re-emitted the trigger without the unwinding that goes with it"
        );
        // And when the branch resolves on its first reading instead, which is
        // the path that was never broken. The `(` is content of `parameters`,
        // so it carries that context's `meta_content_scope` and nothing of the
        // two frames the trigger unwound.
        assert_eq!(
            stack_at(&set, "PopBranch", "@b() tail\n", "punctuation.section.group.begin.popbranch"),
            "source.popbranch meta.annotation.popbranch punctuation.section.group.begin.popbranch",
            "the `pop: 2` stopped working where it always worked"
        );
    }

    /// An embedded syntax keeps the scope the host gave it, and the host
    /// keeps its own after the escape.
    ///
    /// A v2 host's `embed_scope` *replaces* the guest's `meta_content_scope`:
    /// the wrapper frame carries both, and the guest's own push is suppressed.
    /// The pops have to know that, and they cannot work it out from the stack
    /// afterwards — which is why the frame records it
    /// (`StateLevel::mcs_suppressed` in the fork).
    ///
    /// Without that, the guest's first `set:` popped an atom nothing had
    /// pushed and the stack ran one short from there on: in a Markdown
    /// document a ```bash fence lost `source.shell.bash`, and closing it then
    /// took `text.html.markdown` — the document's own root scope — off with
    /// it, so a second fence popped an empty stack. ST is the oracle for both
    /// halves (`tools/sublime-oracle/probes/mdfence.probe`), and this is that
    /// shape in two definitions.
    #[test]
    fn an_embedded_syntax_keeps_its_scope_and_gives_the_host_its_own_back() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: Guest
scope: source.guest
version: 2
file_extensions: [guest]
contexts:
  main:
    - meta_content_scope: source.guest
    - match: 'a'
      scope: keyword.a.guest
      set: after-a
  after-a:
    - match: 'b'
      scope: keyword.b.guest
"#,
            r#"%YAML 1.2
---
name: Host
scope: text.host
version: 2
file_extensions: [host]
contexts:
  main:
    - meta_content_scope: text.host
    - match: '<'
      scope: punctuation.begin.host
      embed: scope:source.guest
      embed_scope: meta.embedded.host
      escape: '>'
    - match: 'c'
      scope: keyword.c.host
"#,
        ]);
        let seen = scopes(&set, "Host", "<ab>c\n");
        assert!(
            seen.iter().any(|s| s.contains("keyword.b.guest")
                && s.contains("meta.embedded.host")
                && s.contains("text.host")),
            "the guest lost the scope the host embedded it under: {seen:?}"
        );
        assert!(
            seen.iter()
                .any(|s| s.contains("keyword.c.host") && s.contains("text.host")),
            "the host did not get its own scope back after the escape: {seen:?}"
        );
    }

    /// A branch point created while an earlier one is being replayed belongs
    /// to the line being replayed, not to the line the parser is on.
    ///
    /// A cross-line `fail` re-reads the buffered lines under the next reading,
    /// and that re-reading can open branch points of its own. `line_number`
    /// does not move for a replay — it counts `parse_line` calls — so those
    /// branch points were stamped with the line the parser had reached, and
    /// the next `fail` for one of them compared the two, found them equal, and
    /// took the *same-line* path: it rewound the cursor into the current line
    /// to a position belonging to an earlier one. Two more things were
    /// relative to the wrong line with it — where in the buffer the replay
    /// starts, and what the line had already been given before the re-parse
    /// resumed, without which the correction came out empty and wiped the
    /// line it was for.
    ///
    /// Here `Z` fails the outer branch, whose replay of line 1 opens the inner
    /// one, and then `Z` fails that. Both readings have to reach line 1: the
    /// correction for it carries `second.a` from the outer branch's second
    /// reading and `inner.second` from the inner's.
    ///
    /// CommonMark's example 91 is the real file — `` `Foo `` then `----`, an
    /// unterminated code span before a setext underline, where the code-span
    /// branch is opened by the setext branch's replay. Markdown was 988
    /// failing assertions and is 48; C# 263 and 7; JavaScript and LaTeX 230
    /// and 76 to zero.
    #[test]
    fn a_branch_opened_by_a_replay_belongs_to_the_line_being_replayed() {
        let set = set_of(&[r#"%YAML 1.2
---
name: Nested
scope: source.nested
file_extensions: [nested]
contexts:
  main:
    - match: '(?=A)'
      branch_point: outer
      branch: [outer-first, outer-second]
  outer-first:
    - match: 'A'
      scope: first.a
      set: outer-first-body
  outer-first-body:
    - match: 'Z'
      fail: outer
    - match: '\w'
  outer-second:
    - match: 'A'
      scope: second.a
      set: inner-holder
  inner-holder:
    - match: '(?=B)'
      branch_point: inner
      branch: [inner-first, inner-second]
    - match: '\w'
  inner-first:
    - match: 'B'
      scope: inner.first
      set: inner-first-body
  inner-first-body:
    - match: 'Z'
      fail: inner
    - match: '\w'
  inner-second:
    - match: 'B'
      scope: inner.second
      set: inner-second-body
  inner-second-body:
    - match: '\w'
"#]);
        let syntax = set.find_syntax_by_name("Nested").expect("the syntax");
        let mut state = ParseState::new(syntax);
        // The last correction offered for line 1, which is the one a consumer
        // keeps: a later correction for a line replaces an earlier one.
        let mut line_one = None;
        for line in "AB\nZ\n".split_inclusive('\n') {
            let out = state.parse_line(line, &set).expect("the line parses");
            for (which, ops) in out.replayed {
                if which == 1 {
                    line_one = Some(ops);
                }
            }
        }
        let ops = line_one.expect("line 1 was never corrected");
        let mut stack = ScopeStack::new();
        let mut seen = Vec::new();
        for (_, op) in &ops {
            stack.apply(op).expect("the op applies");
            seen.extend(stack.as_slice().iter().map(|s| s.build_string()));
        }
        assert!(
            seen.iter().any(|s| s == "second.a"),
            "the outer branch's second reading never reached line 1: {seen:?}"
        );
        assert!(
            seen.iter().any(|s| s == "inner.second"),
            "the branch the replay opened rewound into the wrong line: {seen:?}"
        );
    }

    /// A `fail` naming a branch point that was never opened has no effect —
    /// and the rule it is on still matches.
    ///
    /// Sublime's documentation is exact about this: "If a `fail` action
    /// specifies a `branch_point` that was never pushed on the stack, or has
    /// already been popped off of it, it will have no effect." It is the
    /// *action* that has no effect; the rule is a rule like any other, so its
    /// text is consumed and its `scope` applies.
    ///
    /// This fork used to read it the other way — refusing to match at all, on
    /// the argument that not matching is the cheapest way to have no effect —
    /// and that reading is gone with the rest of our `branch`/`fail`. Upstream
    /// takes Sublime at its word, and the corpus agrees with upstream.
    #[test]
    fn a_fail_for_a_branch_point_nobody_opened_has_no_effect() {
        let set = set_of(&[r#"%YAML 1.2
---
name: Groundless
scope: source.groundless
file_extensions: [groundless]
contexts:
  main:
    - match: 'give'
      scope: keyword.give
      fail: never-opened
    - match: 'give'
      scope: fallback.give
    - match: 'up'
      scope: keyword.up
"#]);
        let seen = scopes(&set, "Groundless", "give up\n");
        assert!(
            seen.iter().any(|s| s.contains("keyword.give")),
            "the rule the fail was on did not match: {seen:?}"
        );
        // The whole point of "no effect": the parser does not rewind, does not
        // stall, and reaches the rest of the line.
        assert!(
            seen.iter().any(|s| s.contains("keyword.up")),
            "the line stopped at the fail: {seen:?}"
        );
    }

    /// The other half of change 4: a stray `fail` that matches *empty* must not
    /// hang the parser.
    ///
    /// Letting an unresolvable `fail` through to `perform_op` makes it an
    /// ordinary rule, and `perform_op` does nothing with a `Fail` — so at a
    /// zero-width match nothing changes, the cursor does not move, and the same
    /// rule is chosen again forever. `search_with_end`'s `does_something`
    /// already says this for `MatchOperation::None`; an unresolvable `fail` is
    /// in exactly that position.
    ///
    /// **It is upstream's own test that found it** —
    /// `branch_fail_nonexistent_name`, whose definition is this one — and this
    /// fork cannot run their suite (`cargo test -p syntect` does not compile
    /// here, "What this fork cannot check about itself"). It surfaced when the
    /// changes were ported onto an upstream checkout to be sent, and it is the
    /// first thing that porting caught. A `.sublime-syntax` in the user's own
    /// folder reaches it with two lines, and the editor hangs on the first line
    /// of the first file that uses it.
    #[test]
    fn a_stray_fail_at_a_zero_width_match_does_not_hang() {
        let set = set_of(&[r#"%YAML 1.2
---
name: NoNameTest
scope: source.noname-test
file_extensions: [nonametest]
contexts:
  main:
    - match: '\w+'
      scope: word.noname-test
    - match: '(?=;)'
      fail: nonexistent
"#]);
        let seen = scopes(&set, "NoNameTest", "hello;\n");
        assert!(
            seen.iter().any(|s| s.contains("word.noname-test")),
            "the line was never parsed: {seen:?}"
        );
    }

    /// `embed_scope` replaces the embedded syntax's *scope*, and nothing else
    /// the context it enters happens to carry.
    ///
    /// Version 2 says the host's `embed_scope` replaces the guest's own scope
    /// rather than sitting on top of it. That scope is one atom, and it is on
    /// the stack because `add_initial_contexts` puts it at the front of
    /// `main`'s `meta_content_scope` — so an embed that enters `main` replaces
    /// exactly that atom, and an embed that names a *context* of the guest
    /// instead replaces nothing at all, because that context's
    /// `meta_content_scope` is the guest's own and has nothing to do with the
    /// file scope.
    ///
    /// Skipping the whole `meta_content_scope` on `embed_scope_replaces` alone
    /// was Python's PEP 723 block, where a `# /// script` comment embeds
    /// `scope:source.toml.embedded.python#toml`: TOML's `toml` context lost
    /// `meta.mapping.toml`, and then `table-key-accessor`'s `clear_scopes: 1`
    /// took `source.toml.embedded.python` off in its place — the one atom
    /// every assertion in the block is about. 32 of
    /// `syntax_test_python.py`'s, and the stacks now match what ST reports
    /// column by column (`tools/sublime-oracle/`, the `pep723` probe).
    #[test]
    fn an_embed_scope_replaces_the_guests_scope_and_not_its_context() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: Guest
scope: source.guest
file_extensions: [guest]
version: 2
contexts:
  main:
    - meta_content_scope: meta.extra.guest
    - match: 'z'
      scope: variable.other.guest
  body:
    - meta_content_scope: meta.body.guest
    - match: 'z'
      scope: variable.other.guest
"#,
            r#"%YAML 1.2
---
name: Host
scope: source.host
file_extensions: [host]
version: 2
contexts:
  main:
    - match: 'a'
      scope: keyword.start.host
      embed: scope:source.guest#body
      embed_scope: meta.embedded.host
      escape: '!'
    - match: 'b'
      scope: keyword.start.host
      embed: scope:source.guest
      embed_scope: meta.embedded.host
      escape: '!'
"#,
        ]);
        // Into a named context of the guest's: it keeps its own scope, and the
        // host's `embed_scope` is simply added.
        assert_eq!(
            stack_at(&set, "Host", "az!\n", "variable.other.guest"),
            "source.host meta.embedded.host meta.body.guest variable.other.guest",
        );
        // Into the guest's `main`: `source.guest` is replaced — and only
        // `source.guest`, so `main`'s own `meta_content_scope` survives.
        assert_eq!(
            stack_at(&set, "Host", "bz!\n", "variable.other.guest"),
            "source.host meta.embedded.host meta.extra.guest variable.other.guest",
        );
    }

    /// The walk that decides which contexts the prototype is kept out of stops
    /// at an `embed:`.
    ///
    /// A context the prototype can reach does not itself get the prototype —
    /// otherwise injecting it would be circular — and upstream follows every
    /// kind of reference to work out which those are. One kind too many: an
    /// `embed:` is entering another grammar with a way out, not a context of
    /// this syntax that the prototype is part of.
    ///
    /// Four probes rather than one, because two rules explain the same file.
    /// `prototype_in_pushed` says a context *pushed* from within the
    /// prototype's reach is prototype-free — ST agrees with upstream there, and
    /// `…_control` shows the prototype is otherwise applied.
    /// `prototype_in_embedded` puts an embed after that push and says the
    /// target keeps its prototype, and `…_plain` says the
    /// `meta_include_prototype: false` in between is not what makes the
    /// difference.
    ///
    /// Haskell is the real file, and the path is five hops: its prototype
    /// includes `preprocessor-pragmas`, which pushes
    /// `preprocessor-pragma-body`, which **embeds**
    /// `preprocessor-pragma-signature-value`, which includes `functions` —
    /// whose branch is how every function declaration in the language is read.
    /// Following the embed marked all of it, so `--` was not a comment inside a
    /// declaration: the `(<:>)` on one line and the `:: a -> Bool` on the next
    /// stopped being one construct the moment a comment sat between them, which
    /// in a syntax test is every time. 43 of `syntax_test_haskell.hs`.
    #[test]
    fn the_prototype_is_kept_out_of_what_it_pushes_and_not_of_what_it_embeds() {
        let set = set_of(&[r#"%YAML 1.2
---
name: Protos
scope: source.protos
file_extensions: [protos]
contexts:
  prototype:
    - include: protorules

  protorules:
    - match: '!'
      scope: keyword.marker
    - match: 'p'
      push: viabody

  viabody:
    - match: 'e'
      embed: shared
      escape: '\#'

  shared:
    - match: 'z'
      scope: variable.shared

  main:
    - match: 'q'
      push: shared
"#]);
        // `shared` is reached from the prototype only through an embed, so it
        // keeps the prototype.
        let embedded = scopes(&set, "Protos", "q!\n");
        assert!(
            embedded.iter().any(|s| s.contains("keyword.marker")),
            "the walk followed an embed and took the prototype off: {embedded:?}"
        );
        // And the half that is upstream's and stays: a context the prototype
        // pushes does not get the prototype back.
        let pushed = scopes(&set, "Protos", "p!\n");
        assert!(
            !pushed.iter().any(|s| s.contains("keyword.marker")),
            "the prototype was applied inside what it pushes: {pushed:?}"
        );
    }

    /// A parent that declares something beats one that only inherited it.
    ///
    /// `extends` takes a *list*, and merging it left to right with "later wins"
    /// is right only among declarations the same distance away. A parent that
    /// writes a variable or a context down beats a parent that merely carries
    /// the base's copy of it — whichever order the two are listed in, so
    /// "later wins" decides a tie and nothing else.
    ///
    /// Asked of Sublime Text rather than argued:
    /// `tools/sublime-oracle/probes/extends_variable_precedence.probe` and
    /// `extends_context_precedence.probe`, each with a `_reversed` twin, are
    /// this shape in both orders, and ST takes the declared one every time.
    ///
    /// `Zsh (for Markdown)` is the real file and it is both halves. It extends
    /// `Bash (for Markdown)` — which sets `no_indent: ^\s*` so that a shebang
    /// inside an *indented* Markdown code fence is still a shebang, and
    /// declares a `main` that recognises a `$ ` interactive prompt — and then
    /// `Zsh`, which extends `Bash` and declares neither. Flat "later wins"
    /// handed `Bash`'s back: 27 of `syntax_test_markdown.md`'s assertions,
    /// where `#!/usr/bin/env zsh` came out `comment.line.number-sign` and
    /// `$ ls` came out as a command called `$`.
    #[test]
    fn a_parent_that_declares_it_beats_a_parent_that_inherited_it() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: VBase
scope: source.vbase
file_extensions: [vbase]
variables:
  mark: ^
contexts:
  main:
    - match: '{{mark}}(x+)'
      captures:
        1: keyword.marked
"#,
            r#"%YAML 1.2
---
name: VLoose
scope: source.vloose
file_extensions: [vloose]
extends: VBase.sublime-syntax
variables:
  mark: ^\s*
"#,
            r#"%YAML 1.2
---
name: VSibling
scope: source.vsibling
file_extensions: [vsibling]
extends: VBase.sublime-syntax
"#,
            r#"%YAML 1.2
---
name: VChild
scope: source.vchild
file_extensions: [vchild]
extends:
  - VLoose.sublime-syntax
  - VSibling.sublime-syntax
"#,
            r#"%YAML 1.2
---
name: VChildReversed
scope: source.vchildreversed
file_extensions: [vchildreversed]
extends:
  - VSibling.sublime-syntax
  - VLoose.sublime-syntax
"#,
            r#"%YAML 1.2
---
name: CBase
scope: source.cbase
file_extensions: [cbase]
contexts:
  main:
    - match: '(x+)'
      captures:
        1: keyword.base
"#,
            r#"%YAML 1.2
---
name: CLoose
scope: source.cloose
file_extensions: [cloose]
extends: CBase.sublime-syntax
contexts:
  main:
    - match: '(y+)'
      captures:
        1: keyword.loose
"#,
            r#"%YAML 1.2
---
name: CSibling
scope: source.csibling
file_extensions: [csibling]
extends: CBase.sublime-syntax
"#,
            r#"%YAML 1.2
---
name: CChild
scope: source.cchild
file_extensions: [cchild]
extends:
  - CLoose.sublime-syntax
  - CSibling.sublime-syntax
"#,
            r#"%YAML 1.2
---
name: CChildReversed
scope: source.cchildreversed
file_extensions: [cchildreversed]
extends:
  - CSibling.sublime-syntax
  - CLoose.sublime-syntax
"#,
        ]);
        // The variable: the base's `^` would not match an indented `xxx`, and
        // the parent that loosened it is the one that said anything about it.
        for name in ["VChild", "VChildReversed"] {
            let seen = scopes(&set, name, "   xxx\n");
            assert!(
                seen.iter().any(|s| s.contains("keyword.marked")),
                "{name} took the inherited variable over the declared one: {seen:?}"
            );
        }
        // And the context, which is the same question about `main`.
        for name in ["CChild", "CChildReversed"] {
            let seen = scopes(&set, name, "yyy\n");
            assert!(
                seen.iter().any(|s| s.contains("keyword.loose")),
                "{name} took the inherited context over the declared one: {seen:?}"
            );
        }
    }

    /// A `captures:` mapping survives a variable that only exists in the parent.
    ///
    /// `parse_captures` used to narrow a mapping to the groups that consume,
    /// there and then, while reading the YAML — but a syntax that `extends`
    /// another is read before its parent's variables have been merged in, and
    /// an unknown variable resolves to the empty string. So a rule whose whole
    /// regex is `{{something_the_parent_defines}}` was measured against `""`,
    /// found to have no capture groups at all, and had every one of its
    /// captures dropped. `re_resolve_all_regexes` then put the *regex* right
    /// and could not put the captures back, because the mapping they were
    /// narrowed from no longer existed.
    ///
    /// Both places it can happen are here: a `captures:` on a plain match, and
    /// the `escape_captures:` of an `embed`. Rails' HTML is the real file — it
    /// extends Sublime's HTML for `{{script_content_begin}}` and
    /// `{{script_content_end}}`, and every `<!--` and `-->` wrapping a
    /// `<script>` lost its comment scopes, along with the whitespace the
    /// embedded source is supposed to keep.
    #[test]
    fn a_capture_survives_a_variable_that_belongs_to_the_parent() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: Base
scope: source.base
file_extensions: [base]
variables:
  tail: '(\s*)(-->)'
contexts:
  main:
    - match: '{{tail}}'
      captures:
        1: meta.space.base
        2: keyword.end.base
"#,
            r#"%YAML 1.2
---
name: Guest
scope: source.guest
hidden: true
contexts:
  main:
    - match: '\w+'
      scope: variable.other.guest
"#,
            r#"%YAML 1.2
---
name: Child
scope: source.child
file_extensions: [child]

extends: Base.sublime-syntax

contexts:
  main:
    - match: '<'
      embed: scope:source.guest
      embed_scope: source.guest.embedded
      escape: '{{tail}}'
      escape_captures:
        1: source.guest.embedded
        2: keyword.end.child
    - match: '{{tail}}'
      captures:
        1: meta.space.child
        2: keyword.end.child
"#,
        ]);
        // The parent, which resolves its own variable, was never affected.
        let base = scopes(&set, "Base", "a -->\n");
        assert!(
            base.iter().any(|s| s.contains("keyword.end.base")),
            "the parent lost its own captures: {base:?}"
        );
        // The child, whose regex is only a name the parent gives meaning to.
        let child = scopes(&set, "Child", "a -->\n");
        assert!(
            child.iter().any(|s| s.contains("keyword.end.child")),
            "a capture was dropped against the unresolved regex: {child:?}"
        );
        assert!(
            child.iter().any(|s| s.contains("meta.space.child")),
            "the whitespace capture was dropped too: {child:?}"
        );
        // And the same mapping on an `embed`'s escape.
        let escaped = scopes(&set, "Child", "<b -->\n");
        assert!(
            escaped.iter().any(|s| s.contains("variable.other.guest")),
            "the embed did not reach the guest: {escaped:?}"
        );
        assert!(
            escaped.iter().any(|s| s.contains("keyword.end.child")),
            "an escape_capture was dropped against the unresolved regex: {escaped:?}"
        );
    }

    /// An `apply_prototype` include puts the other syntax's prototype *before*
    /// its patterns, not after them.
    ///
    /// A prototype outranks the context it is attached to — `find_best_match`
    /// chains `cur_prototype` ahead of `cur_context` — and two patterns that
    /// match at the same position are decided by which is reached first. So an
    /// `include: scope:… / apply_prototype: true` whose prototype is walked
    /// after the included context's own rules is a prototype that can only win
    /// where nothing else matches, which is not what a prototype is for.
    ///
    /// Rails' HAML is the real file: an attribute hash continues onto the next
    /// line when the line ends in `|`, and the rule saying so lives in the
    /// prototype of `Ruby (for HAML)`, which HAML pulls in with
    /// `apply_prototype: true`. Ruby's own bitwise-or rule matches the same
    /// `|` at the same column, so the order was the whole of it: 65 of
    /// `syntax_test_rails.haml`'s assertions, and the attribute hash closing
    /// at the end of the first line instead of the next one.
    #[test]
    fn an_applied_prototype_is_read_before_the_context_it_is_applied_to() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: Guest
scope: source.guest
file_extensions: [guest]
contexts:
  prototype:
    - match: '\|\s*$'
      scope: punctuation.separator.continuation.guest
  main:
    - match: '\|'
      scope: keyword.operator.bitwise.guest
"#,
            r#"%YAML 1.2
---
name: Host
scope: source.host
file_extensions: [host]
contexts:
  main:
    - include: scope:source.guest
      apply_prototype: true
"#,
        ]);
        // The guest on its own has always read its own prototype first.
        let alone = scopes(&set, "Guest", "a |\n");
        assert!(
            alone
                .iter()
                .any(|s| s.contains("punctuation.separator.continuation.guest")),
            "the guest's own prototype did not win: {alone:?}"
        );
        // And through the host's include it must read the same way.
        let through = scopes(&set, "Host", "a |\n");
        assert!(
            through
                .iter()
                .any(|s| s.contains("punctuation.separator.continuation.guest")),
            "the applied prototype was read after the context: {through:?}"
        );
        assert!(
            !through
                .iter()
                .any(|s| s.contains("keyword.operator.bitwise.guest")),
            "the context's own rule took the match the prototype should have: {through:?}"
        );
    }

    /// `clear_scopes` is applied before the meta scopes, so a `pop: N + set:`
    /// restores before it pops.
    ///
    /// Sublime documents the order — `clear_scopes` "is applied before
    /// `meta_scope` and `meta_content_scope`" — and the parser counts each
    /// unwound frame's *full* meta scopes when it pops them. With a
    /// `clear_scopes:` on the context being left, part of that total is in
    /// `clear_stack` rather than on the live stack, so popping the full count
    /// takes atoms from frames *below* the ones being popped.
    ///
    /// This is the shape Batch File hits, minus the batch: three frames, the
    /// innermost clearing a scope, and a rule that pops two of them and sets a
    /// third. `meta.command` belongs to the outermost frame, which is not being
    /// popped, and it is what an over-pop eats.
    #[test]
    fn a_pop_n_set_restores_cleared_scopes_before_it_pops() {
        let set = set_of(&[r#"%YAML 1.2
---
name: PopSet
scope: source.popset
version: 2
file_extensions: [popset]
contexts:
  main:
    - match: 'c'
      scope: keyword.open
      push: outer
  outer:
    - meta_content_scope: meta.command
    - match: 's'
      push: mid
  mid:
    - meta_content_scope: meta.mid
    - match: 'q'
      push: inner-end
  inner-end:
    - clear_scopes: 1
    - match: '"'
      scope: punctuation.end
      pop: 2
      set: tail
  tail:
    - match: 'T+'
      scope: variable.tail
"#]);
        let seen = scopes(&set, "PopSet", "csq\"TTT\n");
        let tail: Vec<_> = seen.iter().filter(|s| s.contains("variable.tail")).collect();
        assert!(!tail.is_empty(), "the tail was never reached: {seen:?}");
        // The outermost frame was not popped, so its `meta_content_scope` is
        // still on the stack over the tail. Without the Restore-before-Pop it is
        // what the over-pop consumed.
        assert!(
            tail.iter().all(|s| s.contains("meta.command")),
            "the frame below the popped ones lost its meta_content_scope: {tail:?}"
        );
    }



    /// Change 23: a `pop: N + set:` unwinds one frame at a time, and a frame
    /// with `clear_scopes` puts its atoms back before the frames under it are
    /// touched.
    ///
    /// This is change 21's ordering for the `set:` path. The atoms a
    /// `clear_scopes` took are the ones the frames below pushed, so while it is
    /// in force they sit in the clear stack and not on the live one; adding
    /// every unwound frame's `meta_scope` into one `Pop` — which is what this
    /// did — takes that many *live* atoms and eats them off the bottom.
    ///
    /// `RegExp (Basic)` is the file. `group-start` fires
    /// `pop: 3, set: [group-body-extended, maybe-unexpected-quantifiers]` on
    /// `(?x:`, into a target carrying `clear_scopes: 1` over a two-atom
    /// `meta_scope`, and the atom that went missing was the embedded syntax's
    /// own `source.regexp` — the corpus' last scope-stack divergence and
    /// Python's last failing assertion, both at the close of a `(?ix: … )`.
    /// Sublime Text's columns are in
    /// `tools/sublime-oracle/probes/regexp_modes.probe`.
    ///
    /// The shape here is that one with the names shortened: a guest scope, a
    /// frame whose `meta_scope` the target's `clear_scopes` takes, and a
    /// `pop: 3 + set:` back into the same target.
    #[test]
    fn a_pop_n_set_unwinds_a_cleared_frame_without_eating_the_one_below() {
        let set = set_of(&[r#"%YAML 1.2
---
name: ModeSet
scope: source.modeset
version: 2
file_extensions: [modeset]
contexts:
  main:
    - match: 'e'
      push: guest
  guest:
    - meta_content_scope: source.guest
    - match: 'b'
      push: base
  base:
    - meta_scope: meta.mode
    - match: '\('
      scope: punctuation.begin
      push: [body, mid, start]
  start:
    - meta_include_prototype: false
    - match: 'x:'
      scope: storage.modifier
      pop: 3
      set: [body, mid]
    - match: ''
      pop: 1
  body:
    - clear_scopes: 1
    - meta_scope: meta.group meta.mode
    - match: 'z'
      scope: variable.z
  mid:
    - match: '(?=z)'
      pop: 1
"#]);
        let seen = scopes(&set, "ModeSet", "eb(x:z\n");
        let z: Vec<_> = seen.iter().filter(|s| s.contains("variable.z")).collect();
        assert!(!z.is_empty(), "the body was never reached: {seen:?}");
        assert!(
            z.iter().all(|s| s.contains("source.guest")),
            "the frame under the one being replaced was eaten: {z:?}"
        );
        // And the target replaced the frame rather than stacking on it: one
        // `meta.group`, not two.
        assert!(
            z.iter()
                .all(|s| s.matches("meta.group").count() == 1),
            "the target's meta_scope was pushed over the leaving frame's: {z:?}"
        );
    }

    /// The trigger of a `pop: N + set:` whose target clears sees the unwound
    /// stack, not the leaving frame's `meta_scope` under the target's.
    ///
    /// The frames a `pop: N + set:` unwinds *do* reach its trigger token — that
    /// is `a_pop_n_push_is_a_lookahead_and_a_pop_n_set_is_not`, asked of ST —
    /// but when the target carries a `clear_scopes` that is emitted before the
    /// trigger, the clear and the frames it counts against are the same stack,
    /// and ST has unwound them first.
    ///
    /// **Asked**: `tools/sublime-oracle/probes/regexp_modes.probe`, `(?ix:` in
    /// `RegExp (Basic)`, where `group-start` fires `pop: 3, set:
    /// [group-body-extended, maybe-unexpected-quantifiers]` into a target whose
    /// `clear_scopes: 1` is exactly this shape. ST gives the trigger
    /// `source.regexp meta.group.regexp meta.mode.extended.regexp
    /// storage.modifier.mode.regexp` — one `meta.group.regexp`. This parser had
    /// two, the target's `meta_scope` pushed over the leaving frame's.
    ///
    /// The same definition as
    /// `a_pop_n_set_unwinds_a_cleared_frame_without_eating_the_one_below`, which
    /// asks the other half of the question — what the *body* after the trigger
    /// comes out with — and which this change leaves where it was.
    #[test]
    fn a_pop_n_set_trigger_sees_the_frames_its_target_clears_already_unwound() {
        let set = set_of(&[r#"%YAML 1.2
---
name: ModeSetTrigger
scope: source.modeset
version: 2
file_extensions: [modeset]
contexts:
  main:
    - match: 'e'
      push: guest
  guest:
    - meta_content_scope: source.guest
    - match: 'b'
      push: base
  base:
    - meta_scope: meta.mode
    - match: '\('
      scope: punctuation.begin
      push: [body, mid, start]
  start:
    - meta_include_prototype: false
    - match: 'x:'
      scope: storage.modifier
      pop: 3
      set: [body, mid]
    - match: ''
      pop: 1
  body:
    - clear_scopes: 1
    - meta_scope: meta.group meta.mode
    - match: 'z'
      scope: variable.z
  mid:
    - match: '(?=z)'
      pop: 1
"#]);
        let trigger = stack_at(&set, "ModeSetTrigger", "eb(x:z\n", "storage.modifier");
        assert_eq!(
            trigger, "source.modeset source.guest meta.group meta.mode storage.modifier",
            "the target's meta_scope was pushed over the leaving frame's"
        );
    }

    /// `pop: N` + `push:` is a lookahead; `pop: N` + `set:` stacks.
    ///
    /// Sublime documents the first half — "for `push`, `embed` and `branch`
    /// actions, the pop treats the match as if it were a lookahead, which means
    /// the match will not receive the `meta_scope` of the contexts that are
    /// popped" — and the sentence after it, about a match receiving the
    /// `meta_scope` "of the context being popped *and* the context being
    /// pushed", reads as the `set` case but does not say so.
    ///
    /// **So both were asked of Sublime Text**, with
    /// `tools/sublime-oracle/probes/PopPush.sublime-syntax`, which is this
    /// definition. Three frames, a `pop: 2` on the innermost, and every frame's
    /// `meta_scope` distinct so the trigger's stack names exactly which ones
    /// reached it. ST answers:
    ///
    /// - `pop: 2 + push:` -> `source meta.tail keyword.trigger` — the target's
    ///   `meta_scope`, and not one atom of the two frames being unwound.
    /// - `pop: 2 + set:`  -> `source meta.outer meta.mid meta.tail
    ///   keyword.trigger` — every frame it unwinds, plus the target.
    ///
    /// The `set` half is what this parser already did, which is evidence against
    /// upstream's #683: it would take the deeper frames off that trigger. The
    /// `push` half is upstream's #687, and before it this parser did the exact
    /// inverse — the popped frames' scopes on the trigger and the target's
    /// missing — because the loader never recognised `pop: N + push:` at all and
    /// dropped the push (#667), so the tail context was never entered.
    /// **The definition is the probe file itself**, `include_str!`d rather than
    /// copied. A copy went stale the first time the probe grew two more shapes,
    /// and a stale copy makes this test meaningless in the worst way: it asserts
    /// what ST said about a definition it is no longer testing. The file ST is
    /// given and the file this parses have to be the same bytes.
    #[test]
    fn a_pop_n_push_is_a_lookahead_and_a_pop_n_set_is_not() {
        let set = set_of(&[include_str!(
            "../../tools/sublime-oracle/probes/PopPush.sublime-syntax"
        )]);

        let push = scopes(&set, "PopPush", "pmXTTT\n");
        assert!(
            push.iter().any(|s| s == "source.poppush meta.tail.push keyword.trigger.push"),
            "the `pop: 2 + push:` trigger is not a lookahead: {push:?}"
        );
        // And the push happened at all, which is the other half of it.
        assert!(
            push.iter().any(|s| s.contains("variable.tail.push")),
            "the push was dropped, so the tail context was never entered: {push:?}"
        );

        // `embed:` and `branch:` are the same rule — the reference names all
        // three — and ST answers the same way for both.
        for (input, kind) in [("efZVVV\n", "embed"), ("bgWQQQ\n", "branch")] {
            let seen = scopes(&set, "PopPush", input);
            assert!(
                seen.iter()
                    .any(|s| *s == format!("source.poppush meta.tail.{kind} keyword.trigger.{kind}")),
                "the `pop: 2 + {kind}:` trigger is not a lookahead: {seen:?}"
            );
            assert!(
                seen.iter().any(|s| s.contains(&format!("variable.tail.{kind}"))),
                "`pop: 2 + {kind}:` never entered its target: {seen:?}"
            );
        }

        let set_shape = scopes(&set, "PopPush", "snYUUU\n");
        assert!(
            set_shape.iter().any(|s| s
                == "source.poppush meta.outer.set meta.mid.set meta.tail.set keyword.trigger.set"),
            "the `pop: 2 + set:` trigger lost a frame it unwinds: {set_shape:?}"
        );
    }












    /// A cross-line `fail` says *which* line each correction is for.
    ///
    /// The parser buffers lines while a branch point is open, and a `fail` two
    /// lines later rewinds and re-parses them under the other alternative. Those
    /// corrections come back in `ParseLineOutput::replayed`, and upstream hands
    /// them out positionally — the i-th entry for the i-th buffered line — while
    /// also *appending* a second run when a second fail fires on the same line.
    /// Both cannot hold, and the consequence is measurable: pairing by position
    /// put one line's ops on another's text and took ShellScript from 893
    /// failing assertions to 2,691. Tagged with the line, the same corpus goes
    /// the other way, to 769.
    ///
    /// So this pins the tag rather than the colouring: `d` opens a branch, `q`
    /// is buffered under the first alternative, and `z` on the third line fails
    /// it — which must correct lines 1 and 2, and say so.
    #[test]
    fn a_cross_line_fail_names_the_lines_it_corrects() {
        use syntect::parsing::ParseState;
        let set = set_of(&[r#"%YAML 1.2
---
name: Late
scope: source.late
file_extensions: [late]
contexts:
  main:
    - match: 'd'
      scope: keyword.d
      branch_point: bp
      branch:
        - alt-a
        - alt-b
  alt-a:
    - meta_scope: meta.a
    - match: '(?=z)'
      fail: bp
    - match: '\S'
      scope: other.a
  alt-b:
    - meta_scope: meta.b
    - match: '\S'
      scope: other.b
"#]);
        let syntax = set.find_syntax_by_name("Late").expect("late");
        let mut state = ParseState::new(syntax);
        let mut corrected: Vec<(usize, Vec<usize>)> = Vec::new();
        for (n, line) in "d\nq\nz\n".split_inclusive('\n').enumerate() {
            let out = state.parse_line(line, &set).expect("parses");
            if !out.replayed.is_empty() {
                corrected.push((n + 1, out.replayed.iter().map(|(at, _)| *at).collect()));
            }
        }
        assert_eq!(
            corrected,
            vec![(3, vec![1, 2])],
            "the fail on line 3 should correct lines 1 and 2, and name them"
        );
    }


    /// More branch points on one line than the parser will hold.
    ///
    /// `MAX_BRANCH_POINTS` is 32 and the oldest is dropped to make room, so a
    /// line cannot grow the list without bound. What has to keep working is the
    /// *current* decision: every word here opens a point, fails, and is read
    /// the second way, well past the point where the early ones have been
    /// forgotten.
    #[test]
    fn a_line_may_open_more_branch_points_than_the_parser_keeps() {
        let set = set_of(&[BRANCHY]);
        let words = 40;
        let line = format!("{}\n", vec!["no"; words].join(" "));
        let taken = scopes(&set, "Branchy", &line)
            .iter()
            .filter(|s| s.contains("second.taken"))
            .count();
        assert!(
            taken >= words,
            "only {taken} of {words} words reached the second reading"
        );
    }

    /// A pattern that can be prefiltered is.
    ///
    /// The prefilter is what took a quarter off the cost of a line, and it is
    /// invisible when it stops working: if `Prefilter::extract` began answering
    /// `None` for everything — a `regex-syntax` upgrade that reads one
    /// construct differently, a guard clause grown too strict — every test here
    /// would still pass, every file would still be coloured correctly, and
    /// colouring would quietly cost what it cost before the fork.
    ///
    /// The patterns are real ones, in the shapes the definitions are full of.
    /// The `None`s are the documented limit and are asserted too: the filter is
    /// a *necessary condition*, so answering `None` is always safe and
    /// answering `Some` wrongly is not.
    #[test]
    fn a_pattern_that_can_be_prefiltered_is() {
        use syntect::parsing::Regex;
        let filtered = |pattern: &str| Regex::new(pattern.to_string()).has_prefilter();

        for pattern in [
            r"\bfn\b",                         // a keyword
            r"(?:pub|impl|struct)\b",          // an alternation of them
            r"//",                             // punctuation
            r"\bmatch\s+",                     // a literal and then a class
            r"</script>",                      // what ends an embed
        ] {
            assert!(filtered(pattern), "no prefilter for {pattern}");
        }

        for pattern in [
            r"^\s*",     // can match nothing: every prefix is the empty one
            r"\w+",      // no literal anywhere in it
            r".",        // nor here
        ] {
            assert!(!filtered(pattern), "a prefilter was built for {pattern}");
        }

        // A pattern `regex-syntax` cannot read at all, that still says what it
        // has to start with. Around half of Sublime's patterns use lookaround,
        // possessive quantifiers or `\h`, and a leading `(?=…)` is the part of
        // that half whose first literal is knowable anyway: over the patterns
        // in Rust, TypeScript, HTML, Python and C++, this is 137 of 301 such
        // patterns and takes coverage from 56% to 67%.
        for pattern in [
            r"(?=</script)",              // what ends an embed, as HTML writes it
            r"(?=\bfn\b)(?<!\.)",         // a lookbehind the parser cannot read
            r"(?=struct\b)\h++",          // `\h` and a possessive, neither of which it reads
            r"(?=[)]end)",                // a bracket inside a class, not the end of the group
        ] {
            assert!(filtered(pattern), "no prefilter for the head of {pattern}");
        }

        for pattern in [
            r"(?!given)\w++",   // negative: says what is *not* there, and rules nothing in
            r"(?=\s*)x++",      // its head can match nothing
            r"a(?=given)b++",   // not at the front, so it is about some other position
        ] {
            assert!(!filtered(pattern), "a prefilter was built for {pattern}");
        }
    }

    /// What upstream's own tests say this editor gets right.
    ///
    /// The corpus is `.syntaxes/Tests/`, and `syntax::conformance` reads its
    /// assertions the way Sublime does. This is the only oracle there is for
    /// what a definition is *supposed* to colour — every other test here was
    /// written by somebody who already believed what the code does.
    ///
    /// **Every folder's count is exact, and `EXPECTED` is the table.** Not a
    /// percentage floor: the one that was here asked for 71% against a real
    /// 99.998%, so a change could have halved the colouring and still passed,
    /// and it could not be raised because the number it would be raised to
    /// needs a whole-corpus run that Java blocks. What is worth catching is not
    /// a collapse — nothing has ever caused one — but a change that fixes one
    /// language and breaks another, which is most of this fork's history. So
    /// the assertion is equality, per folder, and it fails in *both*
    /// directions: a folder that got worse, and a folder that got better while
    /// the table still says what it used to. The second is the point as much
    /// as the first — it is what makes a change say what it actually did.
    ///
    /// `#[ignore]`d and named with the one below, for the same reason: it
    /// reads eight megabytes.
    #[test]
    #[ignore = "reads upstream's whole corpus; make conformance"]
    fn upstreams_own_tests_say_what_this_colours_correctly() {
        // `MURCI_CORPUS=Perl` narrows a run to one folder of it, which is
        // what `make corpus LANG=Perl` sets; `conformance::run` is what reads
        // it. The whole corpus is eight megabytes and about forty seconds; a
        // file that is behaving badly is asked about on its own.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".syntaxes/Tests");
        // Narrowed by *filtering*, not by moving the root: every name in the
        // report has to keep its folder on the front, because the folder is
        // what `EXPECTED` is keyed by. Rooting the run at `Tests/C#` gave
        // names with no folder in them at all.
        let narrowed = std::env::var_os("MURCI_CORPUS")
            .map(|one| one.to_string_lossy().into_owned());
        if !root.is_dir() {
            eprintln!("no corpus at {}: `make syntaxes` fetches it", root.display());
            return;
        }
        let syntaxes = super::Syntaxes::load();
        let report = crate::syntax::conformance::run(&root, syntaxes.set());
        eprintln!(
            "{} files ({} skipped), {} assertions, {} failed — {:.1}% pass",
            report.files,
            report.skipped,
            report.assertions,
            report.failures,
            report.rate()
        );
        eprintln!(
            "{} files pass every assertion; {} do not",
            report.files - report.worst.len(),
            report.worst.len()
        );
        // Before the ranking, because these are the two things that make a
        // ranking lie. A file the parser gave up on is measured as far as it
        // got, and a file whose scope stack diverged has every assertion after
        // the divergence measured against the wrong scopes — so its place in
        // the list below is an artefact of one bad `pop`, not a language that
        // is coloured badly. Reading the ranking without reading these is how
        // 22,035 failures get attributed to Java's definition.
        if report.corrected > 0 {
            eprintln!(
                "{} lines were corrected by a cross-line fail and measured as corrected",
                report.corrected
            );
        }
        // And the assertions the corpus holds that were never asked. ST runs
        // these — they are its symbol index being tested — and there is no
        // symbol index here, so the honest report is the number rather than
        // silence. See `conformance`'s module docs and upstream's #647.
        if report.symbol > 0 {
            eprintln!(
                "{} symbol assertions were not asked: there is no symbol index here",
                report.symbol
            );
        }
        if !report.stopped.is_empty() {
            eprintln!(
                "{} files stopped on a parse error — ours, not the corpus's:",
                report.stopped.len()
            );
            for one in report.stopped.iter().take(12) {
                eprintln!("  {one}");
            }
        }
        if !report.diverged.is_empty() {
            let ops: usize = report.diverged.iter().map(|(_, ops, _)| ops).sum();
            eprintln!(
                "{} files diverged from the parser's scope stack ({ops} ops) — their counts below are artefacts:",
                report.diverged.len()
            );
            for (name, ops, first) in report.diverged.iter().take(12) {
                eprintln!("  {name}: {ops} ops, first at {first}");
            }
        }
        for (name, failed, total) in report.worst.iter().take(12) {
            let artefact = report.diverged.iter().any(|(one, _, _)| one == name);
            let mark = match artefact {
                true => " (diverged — not colouring)",
                false => "",
            };
            eprintln!("  {name}: {failed} of {total}{mark}");
        }
        // A narrowed run keeps every failure rather than two per file, and then
        // printing only sixty of them takes that back: 231 failures came out as
        // 60, which is enough to see a shape and not enough to know it is the
        // only one. So the cap applies to the whole corpus, where the list is
        // six figures long and nobody reads it, and not to the one language
        // somebody asked about — by either name, since `make corpus LANG=Java`
        // is exactly "one language, every failure".
        let cap = match std::env::var_os("MURCI_CONFORMANCE").is_some() || narrowed.is_some() {
            true => usize::MAX,
            false => 60,
        };
        for example in report.examples.iter().take(cap) {
            eprintln!("    {example}");
        }
        for (name, failed, total) in report.per_folder.iter() {
            eprintln!("  {name}: {failed} of {total}");
        }
        // Only when the whole corpus was asked for. `MURCI_CORPUS=Java`
        // is one folder on purpose — it is how a file that is behaving badly
        // gets looked at on its own — and failing it for not being the whole
        // corpus turns `make corpus` into a command that always reports
        // failure and buries the number it was run for.
        if narrowed.is_none() {
            assert!(report.files > 150, "only {} files ran", report.files);
        }
        // Each folder that ran, against the table. A narrowed run checks the
        // one folder it covered and says nothing about the rest, which is what
        // makes `make corpus LANG=X` a check rather than a print-out.
        let mut wrong = Vec::new();
        for (name, failed, total) in report.per_folder.iter() {
            match EXPECTED.iter().find(|(one, _)| one == name) {
                // A folder nobody has written a number for. New in the corpus,
                // or `.` — a file at the root, which is not a language. Either
                // way it is a thing to look at rather than a thing to pass.
                None => wrong.push(format!(
                    "{name} is not in EXPECTED: {failed} of {total} failed — add it with the count it comes out at, or `None` if it cannot finish inside the budget"
                )),
                Some((_, want)) if want != failed => wrong.push(format!(
                    "{name}: {failed} of {total} failed, EXPECTED says {want} — if this is the fix, put {failed} in the table and say what moved it in the commit; never edit the table to make a change pass"
                )),
                Some(_) => {}
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    /// How many assertions each folder of upstream's corpus fails today,
    /// exactly — the whole of what conformance is asserted against.
    ///
    /// A folder is a language, as upstream files them.
    ///
    /// **Never edit an entry to make a change pass.** Going up is a regression
    /// and going down is a fix; both want the diff that caused them named in
    /// the commit alongside the number.
    const EXPECTED: &[(&str, usize)] = &[
        ("ASP",                0),       // of 5,574
        ("ActionScript",       0),       // of 1,054
        ("AppleScript",        0),       // of 3,139
        ("Batch File",         0),       // of 18,521
        ("C#",                 0),       // of 47,814
        ("C++",                0),       // of 8,723
        ("CSS",                0),       // of 18,306
        ("Clojure",            0),       // of 8,568
        ("D",                  0),       // of 10,002
        ("Diff",               0),       // of 201
        ("Erlang",             0),       // of 15,428
        ("Git Formats",        0),       // of 19,715
        ("Go",                 0),       // of 21,714
        ("Graphviz",           0),       // of 1,039
        ("Groovy",             0),       // of 1,283
        ("HTML",               0),       // of 5,510
        ("Haskell",            0),       // of 17,280
        ("JSON",               0),       // of 523
        ("Java",               0),       // of 49,704
        ("JavaScript",         0),       // of 33,009
        ("LaTeX",              0),       // of 15,742
        ("Lisp",               0),       // of 8,222
        ("Lua",                0),       // of 4,192
        ("Makefile",           0),       // of 1,615
        ("Markdown",           0),       // of 25,982
        ("Matlab",             0),       // of 3,028
        ("OCaml",              0),       // of 1,123
        ("Objective-C",        0),       // of 7,063
        ("PHP",                0),       // of 21,338
        ("Pascal",             0),       // of 2,274
        ("Perl",               0),       // of 16,537
        ("Python",             0),       // of 27,957
        ("R",                  0),       // of 1,089
        ("Rails",              0),       // of 4,273
        ("Regular Expressions", 0),       // of 2,722
        ("RestructuredText",   0),       // of 181
        ("Ruby",               0),       // of 4,647
        ("Rust",               0),       // of 12,157
        ("SQL",                0),       // of 46,974
        ("Scala",              0),       // of 5,612
        ("ShellScript",        0),       // of 69,265
        ("TCL",                0),       // of 1,206
        ("TOML",               0),       // of 2,907
        ("Textile",            0),       // of 1,894
        ("XML",                0),       // of 8,473
        ("YAML",               0),       // of 2,655
    ];

    /// A `fail` that fires while a replay is running does not replay itself,
    /// and the reading chosen last is the one that survives.
    ///
    /// `syntax_test_scope_C#7.cs:620` is a tuple *type* declared across four
    /// lines. `parens` is a six-alternative branch point and the cascade does
    /// reach the right one — `paren-tuple-type` never fails — but alternatives
    /// 3 and 4 both used to replay *inside* alternative 2's replay, and when
    /// the inner one finished the outer carried on and re-emitted its own
    /// reading over the lines the inner had just corrected. Corrections are
    /// keyed by line and the last one wins, so the abandoned alternative won:
    /// the construct came out `meta.cast.cs meta.group.cs`.
    ///
    /// Sublime Text has `meta.sequence.tuple.cs` over all four lines — asked
    /// rather than argued, `csharp_tuple_type` in `tools/sublime-oracle/`, and
    /// the columns are in the probe's report. What pins it here is the corrected
    /// reading, not the provisional one: `replayed` carries the lines a
    /// cross-line `fail` rewrote, and reading `ops` alone would assert what the
    /// parser had already abandoned.
    ///
    /// Fails without `ParseState::replay_pending`: the last correction for the
    /// declaration line is alternative 2's, and `meta.cast.cs` is in it.
    /// Upstream's reported hangs and out-of-range ops, on the shipped set:
    /// every op of every line, corrections included, lands inside the line it
    /// is for (#721, #637, #707, #460).
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn upstreams_reported_hangs_and_panics_stay_fixed() {
        if super::without_sublimes_definitions("upstreams_reported_hangs_and_panics_stay_fixed") {
            return;
        }
        let syntaxes = super::Syntaxes::load();
        let set = syntaxes.set();
        for (ext, source) in [
            ("java", "@MultiLineAnnotation(\n  foo = BAR,\n)\nclass X {}\n"),
            ("java", "if (x)\n  return\n}\nif (v.isNull() == TRUE)\n"),
            ("md", "  $$\n\n"),
            ("md", "$$\n\n"),
            ("pl", "if($a=~/(.+)/)\n{\n}\n"),
            ("ts", "i < 0 ? (l) : ([i + 1]);\n"),
            ("js", "{\n    // c\n\n    \"foo\": \"bar\" // c\n\n    /*\n       c\n    */\n}\n"),
        ] {
            let syntax = set.find_syntax_by_extension(ext).expect("the syntax is in the set");
            let lines: Vec<&str> = source.split_inclusive('\n').collect();
            let mut state = ParseState::new(syntax);
            for line in &lines {
                let out = state.parse_line(line, set).expect("the line parses");
                let corrected = out.replayed.iter().map(|(number, ops)| (lines[number - 1], ops));
                for (text, ops) in std::iter::once((*line, &out.ops)).chain(corrected) {
                    assert!(
                        ops.iter().all(|(at, _)| *at <= text.len()),
                        "{ext}: an op past the end of {text:?}: {ops:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_fail_inside_a_replay_does_not_lose_the_reading_that_answered() {
        if super::without_sublimes_definitions(
            "a_fail_inside_a_replay_does_not_lose_the_reading_that_answered",
        ) {
            return;
        }
        let syntaxes = super::Syntaxes::load();
        let set = syntaxes.set();
        let syntax = set.find_syntax_by_name("C#").expect("C# is in the set");
        let source = [
            "class K\n",
            "{\n",
            "    void M()\n",
            "    {\n",
            "        (\n",
            "            string Alpha,\n",
            "            MyString Beta\n",
            "        ) namedLetters = (\"a\", \"b\");\n",
            "    }\n",
            "}\n",
        ];
        // What each line finally comes out as: its own ops, then every
        // correction a later line's `fail` made to it, in the order they
        // arrived. That is the same thing `src/workers/highlight.rs` does with
        // `replayed`, and the whole point of this test is the difference
        // between the two.
        let mut state = ParseState::new(syntax);
        let mut final_ops: Vec<Vec<(usize, syntect::parsing::ScopeStackOp)>> = Vec::new();
        for line in source {
            let out = state.parse_line(line, set).expect("the line parses");
            for (number, ops) in out.replayed {
                // The parser counts lines from one, as `conformance.rs` does.
                if let Some(slot) = number.checked_sub(1).and_then(|i| final_ops.get_mut(i)) {
                    *slot = ops;
                }
            }
            final_ops.push(out.ops);
        }
        // Line 4 is the bare `(` that opens the tuple type; line 7 closes it.
        for line in [4usize, 7] {
            let mut stack = ScopeStack::new();
            let mut seen = Vec::new();
            for (_, op) in &final_ops[line] {
                stack.apply(op).expect("the op applies");
                seen.push(
                    stack
                        .as_slice()
                        .iter()
                        .map(|scope| scope.build_string())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
            assert!(
                seen.iter().any(|one| one.contains("meta.sequence.tuple.cs")),
                "line {line} is not a tuple: {seen:?}"
            );
            assert!(
                !seen.iter().any(|one| one.contains("meta.cast.cs")),
                "line {line} kept the alternative the parser gave up: {seen:?}"
            );
        }
    }

    /// Every line of upstream's own test corpus, through the parser, with the
    /// prefilter checking itself against the engine on every search it skips.
    ///
    /// `.syntaxes/Tests/` is 8 MB of sample code in a couple of hundred
    /// languages, written by the people who write the definitions — the widest
    /// real input this editor has access to. Nothing here asserts what the
    /// scopes should *be*: upstream's assertions are a language of their own
    /// (`^^^` columns, `<-`, `@` labels, closing comment tokens) and reading
    /// them is a piece of work in its own right. What this asserts is the one
    /// thing that needs no oracle — that the parser gets through all of it, and
    /// that the `debug_assert` in `Regex::search` never fires.
    ///
    /// That is not a small thing. It is exactly what caught
    /// `a_lookahead_that_only_governs_one_branch_is_not_a_prefilter`: the bug
    /// had shipped, every test passed, and one OCaml file found it in seconds.
    /// A prefilter is a claim about every pattern in every definition, and the
    /// only way to check a claim that wide is to run something that wide.
    ///
    /// `#[ignore]`d and named, like the bench and the clipboard tests: half a
    /// minute is too long to spend on every `cargo test`. `make conformance`
    /// runs it, and workflow rule 5 asks for it after touching
    /// `vendor/syntect`.
    /// Each file of upstream's corpus, its text, and the definition it is for.
    type Corpus<'s> = Vec<(std::path::PathBuf, String, &'s syntect::parsing::SyntaxReference)>;

    /// Upstream's corpus, read, with the definition each file names in its
    /// header — and how many name one the set does not have. `None` when there
    /// is no corpus to read, which is said once, here.
    fn upstreams_corpus(set: &syntect::parsing::SyntaxSet) -> Option<(Corpus<'_>, usize)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".syntaxes/Tests");
        if !root.is_dir() {
            eprintln!(
                "no corpus at {}: it arrives with the definitions, so this is a \
                 build that has never had a network. `make syntaxes` fetches it.",
                root.display()
            );
            return None;
        }
        let mut files = Vec::new();
        let mut dirs = vec![root.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("the corpus").flatten() {
                let path = entry.path();
                match path.is_dir() {
                    true => dirs.push(path),
                    false => files.push(path),
                }
            }
        }
        files.sort();
        let mut unknown = 0;
        let mut corpus = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            // The first line says which definition the file is for:
            // `// SYNTAX TEST "Packages/C#/C#.sublime-syntax"`.
            let Some(named) = text
                .lines()
                .next()
                .and_then(|first| first.split_once("SYNTAX TEST"))
                .and_then(|(_, rest)| rest.split('"').nth(1))
            else {
                continue;
            };
            let stem = std::path::Path::new(named)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            match set.find_syntax_by_name(&stem) {
                Some(syntax) => corpus.push((file, text, syntax)),
                None => unknown += 1,
            }
        }
        Some((corpus, unknown))
    }

    /// A line parsed in pieces is the line parsed whole: the same ops, the same
    /// corrections, on every line of upstream's corpus, with the parser paused
    /// at every chance it has. The worker parses a long line a slice at a time
    /// so a small file is not kept waiting behind it, and this is what says
    /// the pieces add up. `make conformance` runs it.
    #[test]
    #[ignore = "a minute over 8 MB of upstream's tests; make conformance"]
    fn the_parser_agrees_with_itself_paused_mid_line() {
        let syntaxes = super::Syntaxes::load();
        let set = syntaxes.set();
        let Some((corpus, _)) = upstreams_corpus(set) else {
            return;
        };
        let (mut lines, mut pauses) = (0usize, 0usize);
        for (file, text, syntax) in &corpus {
            let mut whole = syntect::parsing::ParseState::new(syntax);
            let mut pieces = syntect::parsing::ParseState::new(syntax);
            for (number, line) in text.split_inclusive('\n').enumerate() {
                lines += 1;
                let at = number + 1;
                let expected = whole.parse_line(line, set);
                let got = loop {
                    match pieces.parse_line_pausable(line, set, &mut || true) {
                        Ok(Some(out)) => break Ok(out),
                        Ok(None) => pauses += 1,
                        Err(error) => break Err(error),
                    }
                };
                match (expected, got) {
                    (Ok(expected), Ok(got)) => {
                        assert_eq!(got.ops, expected.ops, "{}:{at}", file.display());
                        assert_eq!(got.replayed, expected.replayed, "{}:{at}", file.display());
                    }
                    (Err(_), Err(_)) => {}
                    (expected, got) => panic!("{}:{at}: whole {:?}, in pieces {:?}", file.display(), expected.err(), got.err()),
                }
            }
        }
        eprintln!("{} files, {lines} lines, {pauses} pauses", corpus.len());
        // A pause is offered every few tokens, so a short line never sees one;
        // what this rules out is a corpus that never paused at all.
        assert!(pauses > 0, "nothing paused over {lines} lines");
    }

    #[test]
    #[ignore = "half a minute over 8 MB of upstream's tests; make conformance"]
    fn the_parser_agrees_with_the_engine_over_upstreams_own_tests() {
        let syntaxes = super::Syntaxes::load();
        let set = syntaxes.set();
        let Some((corpus, unknown)) = upstreams_corpus(set) else {
            return;
        };
        let (mut parsed, mut lines) = (0usize, 0usize);
        for (file, text, syntax) in &corpus {
            parsed += 1;
            let mut state = syntect::parsing::ParseState::new(syntax);
            // Corrections applied before anything is applied to the stack, as
            // `conformance.rs` does and as `src/workers/highlight.rs` does.
            //
            // The op stream a line is first handed back is *provisional* while
            // a branch point above it is open: a cross-line `fail` rewinds and
            // re-reads it, and `replayed` is what it comes out as. Applying the
            // provisional stream instead asserts something that was never
            // promised — and it duly failed, on
            // `JavaScript/syntax_test_js.js:791`, a `bar() {}` under a bare
            // `@foo` decorator, with "Tried to restore cleared scopes, but none
            // were cleared". That is the abandoned reading's Restore against a
            // Clear the corrected reading never emitted, and it had been true
            // for as long as this test has existed: nobody saw it because
            // `Java/` sorts before `JavaScript/` and the run never got past it.
            let mut per_line: Vec<Vec<(usize, syntect::parsing::ScopeStackOp)>> = Vec::new();
            for (number, line) in text.split_inclusive('\n').enumerate() {
                lines += 1;
                let at = number + 1;
                let out = state
                    .parse_line(line, set)
                    .unwrap_or_else(|e| panic!("{}:{at}: {e}", file.display()));
                for (of, corrected) in out.replayed {
                    // The parser counts from one.
                    if let Some(slot) = of.checked_sub(1).and_then(|i| per_line.get_mut(i)) {
                        *slot = corrected;
                    }
                }
                per_line.push(out.ops);
            }
            let mut stack = ScopeStack::new();
            for (number, ops) in per_line.iter().enumerate() {
                for (_, op) in ops {
                    // Numbered, because neither of these says anything without
                    // the line: that message over eight megabytes is a needle
                    // with no haystack coordinates.
                    stack.apply(op).unwrap_or_else(|e| {
                        panic!("{}:{}: {e}", file.display(), number + 1)
                    });
                }
            }
        }
        eprintln!("{parsed} of upstream's test files parsed, {lines} lines, {unknown} for definitions not in the set");
        // A floor, not a count: upstream adds and removes tests. What it
        // catches is the corpus quietly not being there, which would make the
        // whole thing pass by doing nothing.
        assert!(parsed > 150, "only {parsed} test files were parsed");
    }

    /// The escape of an `embed` beats an embedded rule that starts earlier in
    /// the line — which is Sublime's answer, and for a long time was not ours.
    ///
    /// This test used to assert the opposite, on purpose. The escape was built
    /// as a `with_prototype` holding a lookahead, and `find_best_match` takes
    /// the leftmost match, so an embedded pattern starting earlier won,
    /// consumed the escape text, and the embed was never left. Java's JavaDoc
    /// is exactly this shape — `javadoc-body` matches `^\s*(\*)?\s*` at
    /// column 0 of `   */` while the escape `\*+/` matches at column 3 — and
    /// the comment ran to the end of the file. Markdown has the same shape.
    /// It was the largest single thing this editor coloured differently from
    /// Sublime, and it was pinned failing-side-up so that the day it changed,
    /// somebody would be told.
    ///
    /// It changed with the upgrade to upstream's master: syntect issue #222,
    /// PR #615, which replaced that rewrite with a native
    /// `MatchOperation::Embed` where the escape is found first and every other
    /// pattern's search is clipped to where it matched. Java's failures went
    /// from 34,106 to 22,035 and Markdown's from 20,303 to 18,985.
    #[test]
    fn the_escape_of_an_embed_beats_an_embedded_rule_that_starts_earlier() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: Host
scope: source.host
file_extensions: [host]
contexts:
  main:
    - match: /\*\*
      scope: comment.begin
      embed: 'scope:source.doc'
      embed_scope: comment.body
      escape: \*+/
      escape_captures:
        0: comment.end
"#,
            r#"%YAML 1.2
---
name: Doc
scope: source.doc
file_extensions: [doc]
contexts:
  main:
    - match: '^\s*(\*)'
      captures:
        1: leading.star
"#,
        ]);
        let syntax = set.find_syntax_by_name("Host").expect("Host");
        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        let mut seen = Vec::new();
        for line in ["/**\n", "   */\n"] {
            for (_, op) in state.parse_line(line, &set).expect("parses").ops {
                stack.apply(&op).expect("applies");
                seen.push(
                    stack
                        .as_slice()
                        .iter()
                        .map(|scope| scope.build_string())
                        .collect::<Vec<_>>()
                        .join(" "),
                );
            }
        }
        assert!(
            seen.iter().any(|s| s.contains("comment.end")),
            "the escape did not end the embed: {seen:?}"
        );
        assert!(
            !seen.iter().any(|s| s.ends_with("leading.star")),
            "an embedded rule starting earlier in the line beat the escape \
             again — this is syntect #222 coming back: {seen:?}"
        );
    }

    /// A leading lookahead that governs only one branch of an alternation is
    /// not a prefilter.
    ///
    /// The bug this is here for shipped, and lasted one commit. `(?=X)|Y` can
    /// match through `Y`, which has never heard of `X`'s literals, so
    /// filtering the whole pattern on them skips searches that would have
    /// matched. These are the real patterns it broke — Ruby, OCaml and Groovy,
    /// where the second branch is `$`: every blank line stopped ending the
    /// context it should have ended, from there to the end of the file.
    ///
    /// It was caught by the `debug_assert` in `search`, which puts every
    /// rejection to the engine it skipped — but only once a corpus wide enough
    /// to contain an OCaml file went through it. That is the lesson worth
    /// keeping more than the fix: the assertion was right and the corpus was
    /// too small.
    #[test]
    fn a_lookahead_that_only_governs_one_branch_is_not_a_prefilter() {
        use syntect::parsing::Regex;
        for pattern in [
            r"(?=(?:end|do)\b(?![?!]))|$",                    // Ruby
            r"(?=\b(type|and|let|end|val)\b)|(?=^\s*$)",       // OCaml
            r"(?=\b(type|val|external|class|module|end)\b)|^\s*$", // OCaml
            r"(?={)|$\n?",                                    // Groovy
        ] {
            assert!(
                !Regex::new(pattern.to_string()).has_prefilter(),
                "the second branch of {pattern} was filtered on the first branch's literals"
            );
        }

        // And the rule is about the *top level* only: an alternation inside
        // the lookahead is still something every match has to start with.
        assert!(
            Regex::new(r"(?=\b(fn|impl|struct)\b)\h++".to_string()).has_prefilter(),
            "an alternation inside the lookahead is not a reason to give up"
        );
    }

    /// Change 22: an `extends` pushes the child's file scope, not the
    /// parent's as well.
    ///
    /// A child that does not declare `main` inherits the parent's, and the
    /// parent's `main` already carries the parent's file scope at position 0 —
    /// its own `add_initial_contexts` put it there. Regenerating `__start` and
    /// `__main` for the child then inserted the child's *in front of* it, so
    /// both were pushed: `Zsh` came out `source.shell.zsh source.shell.bash`
    /// and `Regular Expressions` `source.regexp source.regexp.basic`, where
    /// Sublime Text pushes the child's alone —
    /// `tools/sublime-oracle/probes/regexp_modes.probe` and
    /// `shellscript.probe` asked it directly.
    ///
    /// The extra atom is silent until it is over-popped a few columns later,
    /// which is why 2,722 assertions passed over the top of it.
    #[test]
    fn an_extends_pushes_the_childs_scope_and_not_the_parents() {
        let set = set_of(&[
            r#"%YAML 1.2
---
name: EBase
scope: source.ebase
file_extensions: [eb]

contexts:
  main:
    - match: 'a'
      scope: keyword.a
"#,
            r#"%YAML 1.2
---
name: EChild
scope: source.echild
file_extensions: [ec]

extends: EBase.sublime-syntax

contexts:
  other:
    - match: 'b'
      scope: keyword.b
"#,
        ]);
        for stack in scopes(&set, "EChild", "a\n") {
            assert!(
                !stack.contains("source.ebase"),
                "the parent's file scope was pushed under the child's: {stack}"
            );
        }
        // And the child's own is still there, over the rule it inherited.
        assert!(
            scopes(&set, "EChild", "a\n")
                .iter()
                .any(|stack| stack == "source.echild keyword.a"),
            "the child lost either its scope or the rule it inherited"
        );
    }

    /// The scope stack at every column of one row of a document.
    ///
    /// Like [`columns`], but over several lines and *with the corrections
    /// applied*, as `conformance::run` does it: a line above an open branch is
    /// provisional until the branch resolves, and `replayed` names the lines it
    /// replaces. Reading `ops` alone answers with the reading the parser
    /// abandoned — which is what made a `fail` four lines down look like it did
    /// nothing at all while this file was being written.
    fn rows_at(set: &SyntaxSet, name: &str, text: &str, row: usize) -> Vec<String> {
        let syntax = set.find_syntax_by_name(name).unwrap_or_else(|| panic!("no syntax {name}"));
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let mut state = ParseState::new(syntax);
        let mut per_line: Vec<Vec<(usize, syntect::parsing::ScopeStackOp)>> = Vec::new();
        for line in &lines {
            let parsed = state.parse_line(line, set).expect("the line parses");
            for (at, corrected) in parsed.replayed {
                if let Some(slot) = at.checked_sub(1).and_then(|i| per_line.get_mut(i)) {
                    *slot = corrected;
                }
            }
            per_line.push(parsed.ops);
        }
        let mut stack = ScopeStack::new();
        let mut out = Vec::new();
        for (n, ops) in per_line.into_iter().enumerate() {
            let body = lines[n].trim_end_matches('\n');
            let mut ops = ops.into_iter().peekable();
            let mut here = Vec::new();
            for column in 0..=body.len() {
                while ops.peek().is_some_and(|(at, _)| *at <= column) {
                    let (_, op) = ops.next().expect("peeked");
                    stack.apply(&op).expect("the op applies");
                }
                here.push(
                    stack.as_slice().iter().map(|s| s.build_string()).collect::<Vec<_>>().join(" "),
                );
            }
            for (_, op) in ops {
                stack.apply(&op).expect("the op applies");
            }
            if n == row {
                out = here;
            }
        }
        out
    }

    /// One definition, wrapped in the header the audit's cases share.
    fn one(body: &str) -> String {
        format!(
            "%YAML 1.2\n---\nname: Doc\nscope: source.lang\n\
             file_extensions: [lang]\nversion: 2\n{body}"
        )
    }

    /// One case, in the order it is written: the rule of the specification it
    /// comes from, the definitions to build a set out of, which of them the
    /// text is, the text, the row to look at, and the columns wanted with the
    /// scope each should come out with.
    type Case<'a> = (&'a str, &'a [&'a str], &'a str, &'a str, usize, &'a [(usize, &'a str)]);

    /// Every case, and *all* the disagreements rather than the first.
    ///
    /// **This is the reference read as a specification.** Each case below
    /// quotes the sentence it is about, from
    /// <https://www.sublimetext.com/docs/syntax.html>, and asserts the scope
    /// stack at the columns that sentence decides. Where the reference is
    /// silent — a documented "must" with no stated consequence — the case
    /// carries ST's answer instead, taken with a probe, and says so.
    ///
    /// It exists because the corpus is at zero: with no failing assertion left,
    /// the specification is the only source of bugs that can be read rather
    /// than measured, and it is the only one that finds a bug **no test file
    /// exercises** — which is exactly what the three version gates in changes
    /// 30, 31 and 32 turned out to be.
    ///
    /// A case that fails is not automatically a bug here. The reference is
    /// wrong at least once (change 30) and unspecific in places, so the order
    /// is: reproduce it, ask ST, then decide which of the two is wrong.
    #[track_caller]
    fn agrees(cases: &[Case<'_>]) {
        let mut bad: Vec<String> = Vec::new();
        for (rule, defs, name, text, row, want) in cases {
            let set = set_of(defs);
            let cols = rows_at(&set, name, text, *row);
            for (col, expected) in *want {
                let got = cols.get(*col).map(|s| s.as_str()).unwrap_or("<no such column>");
                if got != *expected {
                    bad.push(format!(
                        "  {rule}\n    column {col} of {:?}\n      want {expected:?}\n      got  {got:?}",
                        text.lines().nth(*row).unwrap_or("")
                    ));
                }
            }
        }
        assert!(
            bad.is_empty(),
            "the reference says otherwise, in {} place(s):\n{}",
            bad.len(),
            bad.join("\n")
        );
    }

    /// Which pattern of a context answers, and where an `include` puts one.
    #[test]
    fn the_reference_on_finding_a_match() {
        agrees(&[
            // "When a context has multiple patterns, the leftmost one will be
            //  found."
            ("the leftmost match wins, not the first rule",
             &[&one("contexts:\n  main:\n    - match: 'b'\n      scope: k.b\n    - match: 'a'\n      scope: k.a\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang k.a"), (1, "source.lang k.b")]),
            // "When multiple patterns match at the same position, the first
            //  defined pattern will be selected."
            ("and at the same position the first defined one does",
             &[&one("contexts:\n  main:\n    - match: 'ab'\n      scope: k.long\n    - match: 'a'\n      scope: k.short\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang k.long"), (1, "source.lang k.long")]),
            ("whichever of the two is longer",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      scope: k.short\n    - match: 'ab'\n      scope: k.long\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang k.short"), (1, "source.lang")]),
            // "They'll be inserted at the position of the include pattern, so
            //  you can still control the pattern order. Any meta patterns
            //  defined in the comments context will be ignored."
            ("an include brings the rules and leaves the meta patterns",
             &[&one("contexts:\n  main:\n    - include: other\n  other:\n    - meta_scope: m.other\n    - match: 'a'\n      scope: k.a\n")],
             "Doc", "a\n", 0, &[(0, "source.lang k.a")]),
            ("an include lands where it is written",
             &[&one("contexts:\n  main:\n    - match: 'ab'\n      scope: k.long\n    - include: other\n  other:\n    - match: 'a'\n      scope: k.short\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang k.long")]),
            ("and one written first is first",
             &[&one("contexts:\n  main:\n    - include: other\n    - match: 'ab'\n      scope: k.long\n  other:\n    - match: 'a'\n      scope: k.short\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang k.short")]),
        ]);
    }

    /// What a context puts on the stack, and what a `clear_scopes` takes off.
    #[test]
    fn the_reference_on_meta_scopes_and_clear_scopes() {
        agrees(&[
            // "meta_scope: This assigns the given scope to all text within this
            //  context, including the patterns that push the context onto the
            //  stack and pop it off."
            ("a meta_scope covers both of its triggers",
             &[&one("contexts:\n  main:\n    - match: '\"'\n      push: string\n  string:\n    - meta_scope: str\n    - match: '\"'\n      pop: true\n")],
             "Doc", "\"a\"\n", 0,
             &[(0, "source.lang str"), (1, "source.lang str"), (2, "source.lang str"), (3, "source.lang")]),
            // "meta_content_scope: As above, but does not apply to the text
            //  that triggers the context (e.g., in the above string example,
            //  the content scope would not get applied to the quote
            //  characters)."
            ("a meta_content_scope covers neither",
             &[&one("contexts:\n  main:\n    - match: '\"'\n      push: string\n  string:\n    - meta_content_scope: str\n    - match: '\"'\n      pop: true\n")],
             "Doc", "\"a\"\n", 0,
             &[(0, "source.lang"), (1, "source.lang str"), (2, "source.lang"), (3, "source.lang")]),
            // "clear_scopes: … It can be an integer, or the value true to
            //  remove all scope names. It is applied before meta_scope and
            //  meta_content_scope."
            ("clear_scopes: true takes everything, and before the meta scopes",
             &[&one("contexts:\n  main:\n    - meta_content_scope: m.main\n    - match: 'x'\n      push: inner\n  inner:\n    - clear_scopes: true\n    - meta_scope: m.inner\n    - match: 'y'\n      pop: true\n")],
             "Doc", "xy\n", 0, &[(0, "m.inner"), (1, "m.inner"), (2, "source.lang m.main")]),
            ("and an integer takes that many",
             &[&one("contexts:\n  main:\n    - meta_content_scope: m.main\n    - match: 'x'\n      push: inner\n  inner:\n    - clear_scopes: 1\n    - meta_scope: m.inner\n    - match: 'y'\n      pop: true\n")],
             "Doc", "xy\n", 0, &[(0, "source.lang m.inner"), (1, "source.lang m.inner"), (2, "source.lang m.main")]),
            // "Meta patterns must be listed first in the context, before any
            //  match or include patterns."  The reference says must and does
            //  not say what happens otherwise. ST applies the meta pattern
            //  anyway — `probes/VerLateMeta.sublime-syntax`, the `late_meta`
            //  job, where the misplaced `meta_scope` is on the trigger and on
            //  the content — and so does this.
            ("a misplaced meta pattern is a meta pattern all the same",
             &[&one("contexts:\n  main:\n    - match: 'x'\n      push: sub\n  sub:\n    - match: 'a'\n      scope: k.a\n    - meta_scope: m.late\n    - match: 'z'\n      pop: true\n")],
             "Doc", "xa\n", 0, &[(0, "source.lang m.late"), (1, "source.lang m.late k.a")]),
        ]);
    }

    /// The six actions a match pattern can carry, and what `pop:` does to each.
    #[test]
    fn the_reference_on_the_actions() {
        agrees(&[
            // "push: … This may be either a single context name, a list of
            //  context names, or an inline, anonymous context."
            ("an inline anonymous context is a context",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      push:\n        - meta_scope: m.inline\n        - match: 'b'\n          pop: true\n")],
             "Doc", "abc\n", 0, &[(0, "source.lang m.inline"), (1, "source.lang m.inline"), (2, "source.lang")]),
            // "The main context uses a match pattern that pushes two contexts
            //  on the stack, with the rightmost context in the list becoming
            //  the topmost context on the stack."
            ("the rightmost context of a push list is on top",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      push: [one, two]\n  one:\n    - meta_scope: m.one\n    - match: 'c'\n      scope: k.one\n  two:\n    - meta_scope: m.two\n    - match: 'b'\n      pop: true\n")],
             "Doc", "abc\n", 0, &[(0, "source.lang m.one m.two"), (2, "source.lang m.one k.one")]),
            // "pop: … An integer greater than zero will pop the corresponding
            //  number of contexts."
            ("pop: 2 pops two of them",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      push: [one, two]\n  one:\n    - meta_scope: m.one\n  two:\n    - meta_scope: m.two\n    - match: 'b'\n      pop: 2\n")],
             "Doc", "abc\n", 0, &[(1, "source.lang m.one m.two"), (2, "source.lang")]),
            // "set: … Any match will receive the meta_scope of the context
            //  being popped and the context being pushed."
            ("a set's trigger wears both contexts' meta scopes",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      push: one\n  one:\n    - meta_scope: m.one\n    - match: 'b'\n      scope: k.trigger\n      set: two\n  two:\n    - meta_scope: m.two\n    - match: 'c'\n      pop: true\n")],
             "Doc", "abc\n", 0, &[(1, "source.lang m.one m.two k.trigger"), (2, "source.lang m.two")]),
            // "For push, embed and branch actions, the pop treats the match as
            //  if it were a lookahead, which means the match will not receive
            //  the meta_scope of the contexts that are popped."
            ("a pop: N + push: trigger is a lookahead and wears none of them",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      push: [one, two]\n  one:\n    - meta_scope: m.one\n  two:\n    - meta_scope: m.two\n    - match: 'b'\n      scope: k.trigger\n      pop: 2\n      push: three\n  three:\n    - meta_scope: m.three\n")],
             "Doc", "abc\n", 0, &[(1, "source.lang m.three k.trigger")]),
            // The lookahead sentence names `push`, `embed` and `branch` and not
            // `set`, whose own entry says the opposite in as many words. ST
            // keeps them (`probes/PopPush.sublime-syntax`) — change 7.
            ("and a pop: N + set: trigger wears what it is unwinding",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      push: [one, two]\n  one:\n    - meta_scope: m.one\n  two:\n    - meta_scope: m.two\n    - match: 'b'\n      scope: k.trigger\n      pop: 2\n      set: three\n  three:\n    - meta_scope: m.three\n")],
             "Doc", "abc\n", 0, &[(1, "source.lang m.one m.two m.three k.trigger"), (2, "source.lang m.three")]),
            // "embed: … While similar to push, it pops out of any number of
            //  nested contexts as soon as the escape pattern is found."
            ("an escape unwinds however deep the embedded syntax got",
             &[&one("contexts:\n  main:\n    - match: '<'\n      embed: inner\n      escape: '>'\n  inner:\n    - match: 'a'\n      push: deeper\n  deeper:\n    - meta_scope: m.deep\n    - match: 'z'\n      scope: k.z\n")],
             "Doc", "<az>t\n", 0, &[(2, "source.lang m.deep k.z"), (3, "source.lang"), (4, "source.lang")]),
            // "escape: … Any backreferences in this pattern will refer to
            //  capture groups in the match regex."
            ("an escape's backreference is the trigger's capture",
             &[&one("contexts:\n  main:\n    - match: '<(\\w)'\n      embed: inner\n      escape: '\\1>'\n  inner:\n    - meta_scope: m.in\n    - match: '\\w'\n      scope: k.w\n")],
             "Doc", "<qazq>t\n", 0, &[(3, "source.lang m.in k.w"), (5, "source.lang"), (6, "source.lang")]),
            // "embed_scope: A scope assigned to all text matched after the
            //  match and before the escape."  "escape_captures: … Use capture
            //  group 0 to apply a scope to the entire escape match."
            ("embed_scope is the text between, and escape_captures 0 the whole escape",
             &[&one("contexts:\n  main:\n    - match: '<'\n      scope: k.open\n      embed: inner\n      embed_scope: m.embedded\n      escape: '>'\n      escape_captures:\n        0: k.close\n  inner:\n    - match: 'a'\n      scope: k.a\n")],
             "Doc", "<a>t\n", 0,
             &[(0, "source.lang k.open"), (1, "source.lang m.embedded k.a"), (2, "source.lang k.close"), (3, "source.lang")]),
            // The reference's own `pop: 1` + `embed:` example, from "Using pop
            // with another action".
            // — and its escape still wears the meta scope of the context the
            // `pop: 1` took off, which the reference does not say either way.
            // ST does (`probes/reference/action_pop_embed.sublime-syntax`), and
            // it is change 34: gone for the embedded text, gone for the
            // character after, on for that one token.
            ("a pop: 1 + embed: leaves the context it fired from, except at its escape",
             &[&one("contexts:\n  main:\n    - match: 'p'\n      push: para\n  para:\n    - meta_scope: m.para\n    - match: '<'\n      scope: k.open\n      pop: 1\n      embed: inner\n      embed_scope: m.embedded\n      escape: '>'\n  inner:\n    - match: 'a'\n      scope: k.a\n")],
             "Doc", "p<a>t\n", 0,
             &[(1, "source.lang k.open"), (2, "source.lang m.embedded k.a"), (3, "source.lang m.para"), (4, "source.lang")]),
            // "branch: Accepts the names of two or more contexts, which are
            //  attempted in order. If a fail action is encountered, the
            //  highlighting of the file will be restarted at the character
            //  where the branch occurred, and the next context will be
            //  attempted."
            ("a branch takes its first reading",
             &[&one(BRANCHING)], "Doc", "az\n", 0, &[(0, "source.lang k.first"), (1, "source.lang")]),
            ("and the next one when that one fails",
             &[&one(BRANCHING)], "Doc", "ab\n", 0, &[(0, "source.lang k.second"), (1, "source.lang")]),
            // "fail: … If a fail action specifies a branch_point that was never
            //  pushed on the stack, or has already been popped off of the
            //  stack, it will have no effect."  Change 4: no effect is *no
            //  effect* — the rule fires, scope and all, rather than stopping
            //  the line.
            // Both are written without a `scope:` beside the `fail:`, and with
            // two alternatives rather than one, because ST will not load a
            // definition that does the first and colours nothing at all in one
            // that does the second — found by asking it
            // (`probes/reference/fail_scope_beside_it`,
            // `branch_one_alternative`). This parser accepts both, which is not
            // a colouring difference; it does mean a case written the other way
            // has no ST answer to be measured against, and the first draft of
            // these two had none.
            ("a fail for a branch point nobody opened is a rule like any other",
             &[&one("contexts:\n  main:\n    - match: 'a'\n      fail: nobody\n    - match: 'b'\n      scope: k.b\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang"), (1, "source.lang k.b")]),
            ("and so is one whose branch point has been popped off",
             &[&one("contexts:\n  main:\n    - match: '(?=a)'\n      branch_point: bp\n      branch: [only, other]\n    - match: 'b'\n      fail: bp\n    - match: 'b'\n      scope: k.b\n  only:\n    - match: 'a'\n      scope: k.a\n      pop: true\n  other:\n    - match: 'a'\n      scope: k.other\n      pop: true\n")],
             "Doc", "ab\n", 0, &[(0, "source.lang k.a"), (1, "source.lang")]),
            // "the corresponding pop pattern in the heredoc context refers to
            //  this captured text with the \1 symbol"
            ("a backreference reaches the push that opened the context",
             &[&one(HEREDOC)], "Doc", "<<<EOT\nbody\nEOT;\nafter\n", 3, &[(0, "source.lang")]),
            ("and does not close on somebody else's",
             &[&one(HEREDOC)], "Doc", "<<<EOT\nEOF;\nafter\n", 2, &[(0, "source.lang m.heredoc")]),
        ]);
    }

    /// A branch whose first reading fails, and a context to fall back to.
    const BRANCHING: &str = "contexts:\n  main:\n    - match: '(?=a)'\n      branch_point: bp\n      branch: [first, second]\n  first:\n    - match: 'a'\n      scope: k.first\n    - match: '(?=z)'\n      pop: true\n    - match: '(?=b)'\n      fail: bp\n  second:\n    - match: 'a'\n      scope: k.second\n    - match: '(?=\\S)'\n      pop: true\n";

    /// The reference's PHP heredoc, whose closing rule is a backreference to
    /// the capture that opened it.
    const HEREDOC: &str = "contexts:\n  main:\n    - match: '<<<(\\w+)'\n      push: heredoc\n  heredoc:\n    - meta_scope: m.heredoc\n    - match: '^\\1;'\n      pop: true\n";

    /// The prototype, `with_prototype`, `apply_prototype` and variables.
    #[test]
    fn the_reference_on_prototypes_and_variables() {
        let host = r#"%YAML 1.2
---
name: Host
scope: source.host
file_extensions: [host]
version: 2
contexts:
  main:
    - include: scope:source.guest
      apply_prototype: true
"#;
        let plain_host = host
            .replace("name: Host", "name: PlainHost")
            .replace("source.host", "source.plainhost")
            .replace("[host]", "[plainhost]")
            .replace("      apply_prototype: true\n", "");
        let guest = r#"%YAML 1.2
---
name: Guest
scope: source.guest
file_extensions: [guest]
version: 2
contexts:
  prototype:
    - match: 'p'
      scope: k.guestproto
  main:
    - match: 'a'
      scope: k.guest
"#;
        agrees(&[
            // "You can do this by creating a context named prototype, it will
            //  be included automatically at the top of every other context,
            //  unless the context contains the meta_include_prototype key."
            ("the prototype is in every context",
             &[&one("contexts:\n  prototype:\n    - match: 'p'\n      scope: k.proto\n  main:\n    - match: 'x'\n      push: sub\n  sub:\n    - meta_scope: m.sub\n")],
             "Doc", "xp\n", 0, &[(1, "source.lang m.sub k.proto")]),
            ("except the ones that say otherwise",
             &[&one("contexts:\n  prototype:\n    - match: 'p'\n      scope: k.proto\n  main:\n    - match: 'x'\n      push: sub\n  sub:\n    - meta_include_prototype: false\n    - meta_scope: m.sub\n")],
             "Doc", "xp\n", 0, &[(1, "source.lang m.sub")]),
            ("and it goes at the top, so it wins a tie",
             &[&one("contexts:\n  prototype:\n    - match: 'a'\n      scope: k.proto\n  main:\n    - match: 'a'\n      scope: k.own\n")],
             "Doc", "a\n", 0, &[(0, "source.lang k.proto")]),
            // "This contains a list of patterns that will be inserted into
            //  every context defined within JavaScript.sublime-syntax … it will
            //  be always be inserted into every referenced context irrespective
            //  of their meta_include_prototype key."
            ("with_prototype ignores meta_include_prototype",
             &[&one("contexts:\n  main:\n    - match: 'x'\n      push: sub\n      with_prototype:\n        - match: 'q'\n          scope: k.wproto\n  sub:\n    - meta_include_prototype: false\n    - meta_scope: m.sub\n    - match: 'a'\n      scope: k.a\n")],
             "Doc", "xqa\n", 0, &[(1, "source.lang m.sub k.wproto"), (2, "source.lang m.sub k.a")]),
            // "(and JavaScript, by transitivity)"
            ("and reaches what the pushed context pushes",
             &[&one("contexts:\n  main:\n    - match: 'x'\n      push: sub\n      with_prototype:\n        - match: 'q'\n          scope: k.wproto\n  sub:\n    - match: 'y'\n      push: deeper\n  deeper:\n    - meta_scope: m.deep\n    - match: 'a'\n      scope: k.a\n")],
             "Doc", "xyqa\n", 0, &[(2, "source.lang m.deep k.wproto"), (3, "source.lang m.deep k.a")]),
            // "If the key/value pair apply_prototype: true is added to the
            //  include pattern, … then those patterns will also be included."
            ("apply_prototype brings the other syntax's prototype",
             &[host, guest], "Host", "ap\n", 0,
             &[(0, "source.host k.guest"), (1, "source.host k.guestproto")]),
            ("and without it the prototype stays behind",
             &[&plain_host, guest], "PlainHost", "ap\n", 0,
             &[(0, "source.plainhost k.guest"), (1, "source.plainhost")]),
            // "Variables must be defined at the top level of the
            //  .sublime-syntax file, and are referenced within regexes via
            //  {{varname}}. Variables may themselves include other variables."
            ("a variable inside a variable",
             &[&one("variables:\n  ident: '[a-z]+'\n  call: '{{ident}}\\('\ncontexts:\n  main:\n    - match: '{{call}}'\n      scope: k.call\n")],
             "Doc", "ab(\n", 0, &[(0, "source.lang k.call"), (2, "source.lang k.call")]),
            // "Note that any text that doesn't match {{[A-Za-z0-9_]+}} won't be
            //  considered as a variable, so regexes can still include literal
            //  {{ characters."
            ("a brace that is not a variable stays a brace",
             &[&one("contexts:\n  main:\n    - match: 'a{2}'\n      scope: k.quant\n    - match: '\\{\\{-'\n      scope: k.braces\n")],
             "Doc", "aa{{-\n", 0, &[(0, "source.lang k.quant"), (2, "source.lang k.braces")]),
        ]);
    }

    /// What an `extends` carries down, and what it does not.
    #[test]
    fn the_reference_on_inheritance() {
        let base = r#"%YAML 1.2
---
name: EBase
scope: source.ebase
file_extensions: [ebase]
version: 2
variables:
  ident: '[a-z]+'
contexts:
  main:
    - match: '{{ident}}'
      scope: k.base
"#;
        let child = |name: &str, tail: &str| {
            format!(
                "%YAML 1.2\n---\nname: {name}\nscope: source.{}\nfile_extensions: [{}]\n\
                 version: 2\nextends: EBase.sublime-syntax\n{tail}",
                name.to_lowercase(),
                name.to_lowercase()
            )
        };
        let plain = child("EChild", "");
        let over = child("EOver", "contexts:\n  main:\n    - match: 'a'\n      scope: k.own\n");
        let prepend = child(
            "EPrepend",
            "contexts:\n  main:\n    - meta_prepend: true\n    - match: 'a'\n      scope: k.own\n",
        );
        let append = child(
            "EAppend",
            "contexts:\n  main:\n    - meta_append: true\n    - match: 'a'\n      scope: k.own\n",
        );
        let revar = child("EVar", "variables:\n  ident: '[0-9]+'\n");
        agrees(&[
            // "A syntax using inheritance will inherit the variables and
            //  contexts values from its parent syntax."
            ("a child inherits the contexts and the variables",
             &[base, &plain], "EChild", "ab\n", 0, &[(0, "source.echild k.base")]),
            // "Contexts with the same name will override contexts from the
            //  parent syntax."
            ("a context of the child's own replaces the parent's",
             &[base, &over], "EOver", "ab\n", 0,
             &[(0, "source.eover k.own"), (1, "source.eover")]),
            // "meta_prepend: true — all of the patterns in the extending syntax
            //  will be inserted before those in the parent syntax."
            ("meta_prepend puts the child's rules first",
             &[base, &prepend], "EPrepend", "ab\n", 0,
             &[(0, "source.eprepend k.own"), (1, "source.eprepend k.base")]),
            // "meta_append: true — … inserted after to any existing rules from
            //  a context with the same name in an ancestor syntax definition."
            ("meta_append puts them last, so the parent's answer first",
             &[base, &append], "EAppend", "ab\n", 0,
             &[(0, "source.eappend k.base"), (1, "source.eappend k.base")]),
            // "Thus, an extending syntax may change a variable from a parent
            //  syntax, and all usage of the variable in the parent contexts
            //  will use the overridden value."
            ("the child's variable reaches the parent's own rules",
             &[base, &revar], "EVar", "ab12\n", 0,
             &[(0, "source.evar"), (2, "source.evar k.base")]),
        ]);
    }


    /// Every case of the reference audit, against **ST's own columns**.
    ///
    /// `tools/sublime-oracle/probes/reference/` holds one `.sublime-syntax` per
    /// documented rule, `cases.json` says what to open and where to read, and
    /// `answers.json` is what Sublime Text 4206 answered — written by
    /// `reference_cases()` in `tools/sublime-oracle/`, committed, and asserted
    /// here without needing ST installed. **Both sides read the same files**,
    /// so this cannot decay into a comparison of two different definitions.
    ///
    /// It exists because agreeing with the documentation is not the same as
    /// agreeing with Sublime Text, and this project has the scar: the
    /// reference's capture-order example names the group that keeps its scope
    /// as the one that loses it, and implementing the paragraph would have put
    /// change 30 in backwards. Where a case has no ST answer at all — six of
    /// them are definitions ST refuses to load, two more it loads and then
    /// colours nothing with — the manifest's `note` says so and this asserts
    /// only that the parser does not fall over.
    ///
    /// To re-take the answers: `make oracle`, then rebuild `answers.json` from
    /// `/tmp/murci-oracle/reference_cases.json`. Never edit it by hand to
    /// make a case pass — that is the corpus rule (`EXPECTED`) applied to the
    /// only other record of what ST does.
    #[test]
    fn the_reference_cases_answer_as_sublime_text_does() {
        #[derive(serde::Deserialize)]
        struct Case {
            key: String,
            rule: String,
            syntax: String,
            files: Vec<String>,
            text: String,
            #[serde(default)]
            row: usize,
        }
        #[derive(serde::Deserialize)]
        struct Answer {
            loaded: bool,
            #[serde(default)]
            coloured: bool,
            #[serde(default)]
            columns: Vec<String>,
        }

        let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tools/sublime-oracle/probes/reference");
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(here.join("cases.json")).unwrap())
                .expect("the manifest parses");
        let answers: std::collections::HashMap<String, Answer> =
            serde_json::from_str(&std::fs::read_to_string(here.join("answers.json")).unwrap())
                .expect("the answers parse");
        assert!(cases.len() > 60, "only {} cases", cases.len());

        let mut bad: Vec<String> = Vec::new();
        let mut compared = 0;
        let mut unanswered = 0;
        for case in &cases {
            let answer = answers
                .get(&case.key)
                .unwrap_or_else(|| panic!("no ST answer recorded for {}", case.key));
            let definitions: Vec<String> = case
                .files
                .iter()
                .map(|file| {
                    std::fs::read_to_string(here.join(format!("{file}.sublime-syntax")))
                        .unwrap_or_else(|_| panic!("{file} is in the manifest and not on disk"))
                })
                .collect();
            let borrowed: Vec<&str> = definitions.iter().map(String::as_str).collect();
            let set = set_of(&borrowed);
            // Whatever ST made of it, this must answer rather than panic: the
            // definitions here are the shapes a user's own folder can hold, and
            // one of them — a child whose parent is another version — used to
            // take the process down (change 33).
            let ours = rows_at(&set, &case.syntax, &case.text, case.row);
            if !answer.loaded || !answer.coloured {
                unanswered += 1;
                continue;
            }
            compared += 1;
            if ours.len() != answer.columns.len() {
                bad.push(format!(
                    "  {}: {} columns against ST's {}",
                    case.key,
                    ours.len(),
                    answer.columns.len()
                ));
                continue;
            }
            for (column, (mine, theirs)) in ours.iter().zip(&answer.columns).enumerate() {
                if mine != theirs {
                    bad.push(format!(
                        "  {} column {column}\n    {}\n    ST   {theirs:?}\n    ours {mine:?}",
                        case.key, case.rule
                    ));
                }
            }
        }
        assert!(
            compared > 55,
            "only {compared} cases had an answer to compare ({unanswered} did not)"
        );
        assert!(
            bad.is_empty(),
            "Sublime Text says otherwise, in {} place(s):\n{}",
            bad.len(),
            bad.join("\n")
        );
    }

    /// "the highlighting engine will not rewind more than 128 lines when a fail
    /// occurs" — and it is exactly 128.
    ///
    /// The number is documented rather than an implementation detail, which
    /// makes it worth pinning to the line: 127 lines between the branch and the
    /// `fail` still swaps the reading, and 128 does not. Everything above the
    /// branch keeps the reading the parser had, which is what the bound is for
    /// — a document where every line could be revised is a document that cannot
    /// be coloured incrementally.
    #[test]
    fn the_rewind_bound_is_the_documented_128_lines() {
        let far = one("contexts:\n  main:\n    - match: '(?=a)'\n      branch_point: bp\n      branch: [first, second]\n  first:\n    - meta_scope: m.first\n    - match: 'a'\n      scope: k.first\n    - match: 'q'\n      scope: k.q\n      fail: bp\n  second:\n    - meta_scope: m.second\n    - match: 'a'\n      scope: k.second\n");
        let set = set_of(&[&far]);
        let reading = |gap: usize| {
            let text = format!("a\n{}q\n", "n\n".repeat(gap));
            rows_at(&set, "Doc", &text, 0)[0].clone()
        };
        assert_eq!(reading(0), "source.lang m.second k.second");
        assert_eq!(reading(127), "source.lang m.second k.second", "127 lines is within the bound");
        assert_eq!(reading(128), "source.lang m.first k.first", "128 is past it");
        assert_eq!(reading(400), "source.lang m.first k.first");
    }

    /// Upstream's #684: a rule's own `scope:` restating an atom it is unwinding
    /// — and Sublime Text keeps both copies, so there is nothing to collapse.
    ///
    /// #684 says a `pop: N` rule whose `scope:` *begins* with the atoms the
    /// popped frames' `meta_scope` *ends* with produces those atoms once in ST
    /// and twice here, and adds a `pat_scope_skip_count` that drops the matching
    /// pushes and their closing pops. It names Java's
    /// `annotation-qualified-identifier-name` —
    /// `scope: meta.annotation.identifier.java meta.path.java
    /// variable.annotation.java` on a `pop: 2 + branch:` — as the file.
    ///
    /// **Asked, rather than argued**:
    /// `tools/sublime-oracle/probes/DupScope.sublime-syntax` is this definition
    /// and `dup_scope.probe` reads the four columns out of ST 4206. Every one of
    /// them comes back with the repeat on it:
    ///
    /// | shape | ST says the trigger token is |
    /// |---|---|
    /// | `pop: 2 + set:`, target with no `meta_scope`, both frames restated | `meta.outer.dup meta.mid.dup meta.outer.dup meta.mid.dup keyword.trigger.a` |
    /// | the same into a target that has one | `meta.outer.dup meta.mid.dup meta.tail.dup meta.outer.dup meta.mid.dup keyword.trigger.b` |
    /// | only the innermost popped frame restated | `meta.outer.dup meta.mid.dup meta.mid.dup keyword.trigger.d` |
    /// | genuine nesting through a plain `push:` (the negative control) | `meta.nest.dup meta.nest.dup meta.nest.dup keyword.trigger.c` |
    ///
    /// So the premise is false in both of the readings #684 could have: it is
    /// not adjacency (the second shape separates the copies with the target's
    /// `meta_scope` and ST still keeps both) and it is not the atoms alone. This
    /// parser already answers as the application does, atom for atom, and taking
    /// #684 would make all four wrong — which is why it is in "Not ours,
    /// confirmed" in `FORK.md` beside #683, the other PR the application
    /// contradicts.
    ///
    /// Java, the file #684 was measured on, is at zero here without any of this:
    /// its duplicates were changes 26 and 27, machinery that had never been
    /// carried from one path to the other, and not a rule about scope names.
    ///
    /// The definition is `include_str!`d rather than copied, for the reason
    /// `a_pop_n_push_is_a_lookahead_and_a_pop_n_set_is_not` gives: a copy that
    /// drifts asserts what ST said about a file this no longer parses.
    #[test]
    fn a_rule_scope_that_restates_an_unwound_atom_is_not_collapsed() {
        let set = set_of(&[include_str!(
            "../../tools/sublime-oracle/probes/DupScope.sublime-syntax"
        )]);
        // The trigger is the third character of each line and the target's first
        // is the fourth, which is where the probe's carets are.
        for (line, trigger, tail) in [
            (
                "amXTTT\n",
                "source.dupscope meta.outer.dup meta.mid.dup meta.outer.dup meta.mid.dup keyword.trigger.a",
                "source.dupscope variable.tail.a",
            ),
            (
                "bnYUUU\n",
                "source.dupscope meta.outer.dup meta.mid.dup meta.tail.dup meta.outer.dup meta.mid.dup keyword.trigger.b",
                "source.dupscope meta.tail.dup variable.tail.b",
            ),
            (
                "dpZWWW\n",
                "source.dupscope meta.outer.dup meta.mid.dup meta.mid.dup keyword.trigger.d",
                "source.dupscope variable.tail.d",
            ),
            (
                "ctWQQQ\n",
                "source.dupscope meta.nest.dup meta.nest.dup meta.nest.dup keyword.trigger.c",
                "source.dupscope meta.nest.dup meta.nest.dup variable.tail.c",
            ),
        ] {
            let seen = columns(&set, "DupScope", line);
            assert_eq!(seen[2], trigger, "the trigger of {line:?}");
            assert_eq!(seen[3], tail, "the target of {line:?}");
        }
    }

}

#[cfg(test)]
mod list_tests {
    /// The list the status bar offers is the syntaxes a *file* can be, not the
    /// fragments the definitions include in each other — `Regular Expressions
    /// (Javascript)` is a piece of the JavaScript definition, never a file.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_syntax_list_leaves_the_fragments_out() {
        let syntaxes = super::Syntaxes::load();
        let names = syntaxes.names();
        assert!(names.iter().any(|n| &*n.name == "JavaScript"));
        assert!(!names.iter().any(|n| n.name.starts_with("Regular Expressions")));
        assert!(names.len() < syntaxes.count());
    }

    /// Every row says where its definition came from, and the caption the menu
    /// draws is that answer in front of the name.
    ///
    /// The four sources are four different projects, and two of them can carry
    /// a definition for the same language — which is the whole reason a row
    /// says. `Plain Text` is `syntect`'s own and the only thing in that tier,
    /// which is what makes it the one row here that can be named outright.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn every_syntax_says_where_it_came_from() {
        use super::Source;
        let syntaxes = super::Syntaxes::load();
        let names = syntaxes.names();
        for syntax in &names {
            assert_eq!(
                *syntax.caption,
                format!("{}{}", syntax.source.prefix(), syntax.name),
                "{}", syntax.name
            );
        }
        let plain = names
            .iter()
            .find(|n| &*n.name == "Plain Text")
            .expect("Plain Text is in the list");
        assert_eq!(plain.source, Source::Syntect);
        // Sublime ships JavaScript and the third-party set does not get to
        // answer for it; it ships nothing for Zig, so that one is `bat`'s. Both hold
        // only where upstream was actually fetched — a build with no network
        // has neither.
        if super::REPORT.contains("definitions=0") {
            return;
        }
        let of = |name: &str| names.iter().find(|n| &*n.name == name).map(|n| n.source);
        assert_eq!(of("JavaScript"), Some(Source::Sublime));
        assert_eq!(of("Zig"), Some(Source::Bat));
    }

    /// The languages Sublime ships nothing for are still here.
    ///
    /// These used to arrive as a `bincode` dump from the `two-face` crate, and
    /// they now arrive as YAML from the repositories `bat` pins — which is what
    /// freed the parser underneath from having to keep the shape that dump was
    /// written in. The list is what somebody would notice losing: a Dockerfile,
    /// a `Cargo.toml`, a Svelte component. If one of them stops being fetched,
    /// it comes out as plain text and nothing else says so.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn the_languages_sublime_ships_none_of_are_still_here() {
        let syntaxes = super::Syntaxes::load();
        let names = syntaxes.names();
        for name in [
            "CMake", "CoffeeScript", "Crystal", "Dart", "Dockerfile", "DotENV", "Elixir",
            "Elm", "Fortran (Modern)", "GDScript (Godot Engine)", "GLSL", "GraphQL",
            "Julia", "Kotlin", "Less", "Lean 4", "nginx", "Nim", "Nix", "Odin",
            "Protocol Buffer", "Puppet", "QML", "Racket", "SCSS", "Solidity", "Svelte",
            "Swift", "SystemVerilog", "TOML", "Terraform", "Typst", "VimL",
            "Vue Component", "WGSL", "Zig",
        ] {
            assert!(
                names.iter().any(|n| &*n.name == name),
                "no `{name}` in the set — {} definitions from the third-party folder",
                crate::syntax::sublime::counted("third-party")
            );
        }
    }

    /// A name two sources answer to is offered once, as the source that wins.
    ///
    /// The menu is a list of answers, and the answer to `JavaScript` is
    /// whichever definition `resolve` reaches. Offering the other one under a
    /// label saying `two-face:` would be a row that colours the file with
    /// something else the moment it is clicked.
    #[test]
    #[ignore = "loads the syntax set; run with `make syntax-tests`"]
    fn a_name_is_offered_once_as_the_source_that_answers_it() {
        let syntaxes = super::Syntaxes::load();
        let names = syntaxes.names();
        let mut seen = std::collections::HashSet::new();
        for syntax in &names {
            assert!(seen.insert(syntax.name.clone()), "{} twice", syntax.name);
            let found = syntaxes.resolve(
                Some(&syntax.name),
                crate::syntax::Language::PlainText,
                None,
                "",
            );
            assert_eq!(
                syntaxes.source_at(syntaxes.index_of(&found)),
                syntax.source,
                "{} is offered as {:?} and resolves elsewhere",
                syntax.name,
                syntax.source
            );
        }
    }

}
