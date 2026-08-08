//! `language-tool.json`: what the prose checker asks, and where it asks it.
//!
//! Spelling and grammar are not a language server's job and not a syntax's —
//! they are a question about the *prose* in a file, which is a different thing
//! from the code around it. The answer comes from a LanguageTool server, which
//! is a thing you run yourself (`docker run … erikvl87/languagetool`, or the
//! standalone jar), so everything about reaching it is a setting: the URL, the
//! language, the variants, the rules you never want to hear from again.
//!
//! It is a file of its own rather than a corner of `settings.json` because it
//! is the only part of the editor's configuration that *grows while you use
//! it*: "ignore this word", "never this rule again", "stop checking strings"
//! all write back here. A file the editor appends to has no business sitting
//! in the middle of the file you hand-edit.
//!
//! Like every other file in the user folder it is JSON with comments, written
//! through [`crate::user::documented`], so the line above each entry saying
//! what it does survives the editor rewriting it.

use serde::{Deserialize, Serialize};

/// A scope selector, however it was written down.
///
/// One string is what the editor writes and what the template ships. A list of
/// strings is what it used to write, and a folder that has one is not an error
/// to shout about: the terms are joined with the comma that divides them and
/// the file means exactly what it meant before. Anything else falls back to
/// nothing rather than taking the whole file down with it — a mistyped scope
/// costs the checking, not the settings.
fn selector<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Written {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Written::deserialize(d) {
        Ok(Written::One(text)) => text,
        Ok(Written::Many(list)) => list.join(", "),
        Err(_) => String::new(),
    })
}

/// Where prose lives, as one selector. Comments in every language, the string
/// literals that are sentences rather than keys, and the file formats that are
/// prose from end to end.
const SCOPES: &str = "comment, string.quoted, text.html.markdown, text.plain, \
                      text.restructuredtext, text.asciidoc, text.tex, text.git, \
                      markup.heading, markup.quote, markup.list";

/// And what is not prose however the above covers it: a fenced code block, a
/// URL, a tag, an embedded language. This selector wins over that one.
const SKIP_SCOPES: &str = "markup.raw, markup.underline.link, meta.embedded, \
                           constant.other.reference, entity.name.tag, \
                           punctuation.definition.tag, string.quoted.other, \
                           comment.block.documentation.directive";

/// The rules that are about *prose on a page* and are wrong about a file of
/// code, off from the start rather than switched off one report at a time.
///
/// Every one of them is right where it came from and noise here: a comment
/// does not start with a capital or end with a full stop, `->` is an operator
/// and not an arrow the writer failed to type, `3x4` is a size, `id` is a
/// field name and not the abbreviation, two spaces are a column somebody
/// aligned, and an unpaired bracket or quote in a comment is nearly always
/// code being talked about. What is left is the part worth hearing: spelling,
/// agreement, repeated words, the sentence that does not parse.
///
/// The ids are English where the rule is (`EN_…`); a rule that the language
/// being checked does not have is simply not there to disable, which costs
/// nothing. Remove a line to hear from it again.
const DISABLED_RULES: &[&str] = &[
    "UPPERCASE_SENTENCE_START",
    "PUNCTUATION_PARAGRAPH_END",
    "SENTENCE_WHITESPACE",
    "WHITESPACE_RULE",
    "CONSECUTIVE_SPACES",
    "COMMA_PARENTHESIS_WHITESPACE",
    "EN_QUOTES",
    "EN_UNPAIRED_QUOTES",
    "EN_UNPAIRED_BRACKETS",
    "DASH_RULE",
    "ELLIPSIS",
    "ARROWS",
    "MULTIPLICATION_SIGN",
    "ID_CASING",
    "FILE_EXTENSIONS_CASE",
];

pub const LANGUAGE_TOOL: &str = "settings/language-tool.json";
pub const DEFAULT_LANGUAGE_TOOL: &str = include_str!("../../assets/settings/language-tool.json");

/// The words the checker has been told to accept, in a file of their own.
///
/// A list the editor *appends to*, one word at a time, for as long as the
/// editor is used — which is a different kind of thing from the settings
/// around it. Keeping it in `language-tool.json` meant the file somebody
/// hand-edits to point at their server grew a thousand-line array in the
/// middle of it, and every "Ignore Word" rewrote the whole of that file to add
/// one string to the end of it. It is still `settings/`, because a word you
/// accept is a decision that outlives the session.
pub const IGNORED_WORDS: &str = "settings/language-tool-ignore.json";
pub const DEFAULT_IGNORED_WORDS: &str =
    include_str!("../../assets/settings/language-tool-ignore.json");

/// The files never to check, which is `session/` for the reason that folder
/// exists: it is a list of *paths on this machine*, accumulated by clicking
/// "Disable File", and it means nothing in anybody else's copy of the project.
/// `settings/` is the part of the folder you would put under version control;
/// this is not that.
pub const SKIPPED_FILES: &str = "session/language-tool.json";
pub const DEFAULT_SKIPPED_FILES: &str = include_str!("../../assets/session/language-tool.json");

/// The one line above each of those two files saying what it is. They are a
/// bare JSON array rather than an object, so they cannot go through
/// [`crate::user::documented`] — but a file with no explanation in it is a file
/// the user has to guess at, and both of these are files they will open.
const IGNORED_WORDS_DOC: &str =
    "Words the spelling checker accepts, one per line. \"Ignore Word\" in the editor's report \
     adds to it, and it is matched without regard to case — a word ignored mid-sentence is \
     ignored at the start of one. Delete a line to hear about that word again.";
const SKIPPED_FILES_DOC: &str =
    "Files the prose checker never looks at, by absolute path. \"Disable File\" in a report adds \
     one and the same entry takes it away again. Paths on this machine, which is why they are \
     here and not in settings/; to switch off a whole kind of file wherever it is, \
     \"skipped_extensions\" in settings/language-tool.json is the one to reach for.";

/// Read a list of strings out of one of those files. A file that is not there
/// is an empty list — the same answer as a file holding `[]`, which is what
/// the editor starts with — and one that will not parse loses only itself.
fn load_list(name: &str) -> Vec<String> {
    let Some(path) = super::dir().map(|d| d.join(name)) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    super::jsonc::from_str(&text).unwrap_or_default()
}

/// And write one back, with its line of explanation above it. One entry per
/// line: this is a file that grows a word at a time, and a thousand words on
/// one line is a file nobody can edit by hand.
fn list_json(doc: &str, list: &[String]) -> Result<String, String> {
    // Nothing in it yet is `[]` on one line, not a bracket with a blank line
    // inside it: that is what the file the user is handed looks like.
    if list.is_empty() {
        return Ok(format!("// {doc}\n[]\n"));
    }
    let mut out = format!("// {doc}\n[\n");
    for (index, item) in list.iter().enumerate() {
        let item = serde_json::to_string(item).map_err(|e| e.to_string())?;
        out.push_str(&format!("  {item}"));
        out.push_str(if index + 1 == list.len() { "\n" } else { ",\n" });
    }
    out.push_str("]\n");
    Ok(out)
}

/// One of the two lists, out of the file it lives in now — or, while that file
/// is still empty and `language-tool.json` still has the entry it used to be,
/// out of there.
///
/// The two lists used to sit in the middle of the settings, so a folder that
/// predates the split has them there. `ensure` writes an empty list into the
/// new file the first time the editor starts, which is why "the new file does
/// not exist yet" is not the test: an empty list and a full old entry means the
/// move has not happened, and it happens here, once. The new file is written
/// straight away, so the next start reads it from its own place.
fn adopt(name: &str, doc: &str, legacy: &Option<serde_json::Value>, key: &str) -> Vec<String> {
    let list = load_list(name);
    if !list.is_empty() {
        return list;
    }
    let moved: Vec<String> = legacy
        .as_ref()
        .and_then(|value| value.get(key))
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default();
    if !moved.is_empty() {
        let _ = save_list(name, doc, &moved);
    }
    moved
}

fn save_list(name: &str, doc: &str, list: &[String]) -> Result<(), String> {
    let path = super::dir().map(|d| d.join(name)).ok_or("no config directory")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    std::fs::write(&path, list_json(doc, list)?).map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LanguageTool {
    /// Whether prose is checked at all. The editor's menu toggles this, and
    /// the toggle writes the file: a checker turned off in a hurry stays off.
    pub enabled: bool,
    /// The server. Nothing is installed and nothing is started — this is a
    /// service you run, and the default is the port the usual container
    /// publishes.
    pub server: String,
    /// What language the prose is in, or `"auto"` to let the server work it
    /// out sentence by sentence.
    pub language: String,
    /// Which variant `auto` should settle on when it recognises a language
    /// that has several. Ignored unless `language` is `"auto"`.
    pub preferred_variants: Vec<String>,
    /// The writer's first language, which is how the server knows to look for
    /// the mistakes speakers of *that* language make in this one. Empty for
    /// nobody in particular.
    pub mother_tongue: String,
    /// Ask for the rules that are off by default because they are opinionated
    /// — style, typography, a comma this side of a clause.
    pub picky: bool,
    /// Where in a file prose lives: the scopes a `.sublime-syntax` gives text
    /// that was written for a person to read. Everything else in the file is
    /// sent as markup — it holds the offsets apart, and the server does not
    /// read it — so a comment inside a function is checked and the function is
    /// not.
    ///
    /// One scope selector, the way a colour scheme writes one — terms divided
    /// by commas, ` - ` to exclude — rather than a list of them, because that
    /// is the language the thing being queried already speaks and it makes a
    /// whole rule fit on one line.
    #[serde(deserialize_with = "selector")]
    pub scopes: String,
    /// Scopes that are *not* prose even when something in `scopes` covers
    /// them: a fenced code block in a markdown file is inside the markdown,
    /// and a URL is not a sentence. This one wins.
    #[serde(deserialize_with = "selector")]
    pub skip_scopes: String,
    /// Extensions never to check, bare and without the dot (`json`, `lock`,
    /// `svg`), or a whole file name for the files that have no extension worth
    /// the name. Compared without regard to case.
    ///
    /// The answer for a *kind* of file, where `skipped_files` is the answer
    /// for one file: a minified bundle, a lock file, a generated dump is prose
    /// to whatever syntax colours it and noise to everybody, in this project
    /// and in the next one. Written here rather than accumulated next door
    /// because it is a decision that travels with the settings.
    pub skipped_extensions: Vec<String>,
    /// Words the checker is to accept. "Ignore Word" adds to it.
    ///
    /// Not in this file: it is a list the editor appends to for as long as it
    /// is used, and it lives in [`IGNORED_WORDS`]. It is held here because
    /// every question asked of it — does this word count — is asked with the
    /// rest of the configuration in hand, and one struct is one thing to send
    /// a worker.
    #[serde(skip)]
    pub ignored_words: Vec<String>,
    /// Files never to check, by path. "Disable File" in a report adds to it —
    /// there is always a file that is prose to a syntax and noise to a person.
    /// In [`SKIPPED_FILES`] rather than in this file, for the same reason and
    /// one more: they are paths on this machine.
    #[serde(skip)]
    pub skipped_files: Vec<String>,
    /// Rules never to hear from again, by id (`MORFOLOGIK_RULE_EN_US`,
    /// `WHITESPACE_RULE`…). "Ignore Rule" adds to it.
    pub disabled_rules: Vec<String>,
    /// Rules to turn on that are otherwise off.
    pub enabled_rules: Vec<String>,
    /// Whole categories to silence (`TYPOS`, `CASING`, `REDUNDANCY`…).
    pub disabled_categories: Vec<String>,
    /// Whole categories to turn on.
    pub enabled_categories: Vec<String>,
    /// Run *only* what `enabled_rules` and `enabled_categories` name.
    pub enabled_only: bool,
    /// Credentials for a premium account, when the server is one.
    pub username: String,
    pub api_key: String,
    /// How long the typing has to stop before a check goes out, in
    /// milliseconds. The check itself is a round trip to a server; firing one
    /// per keystroke would be a request per keystroke and an answer about text
    /// that has already changed.
    pub delay_ms: u64,
    /// The most text sent in one check. What is on screen is far below this in
    /// any ordinary file; the ceiling is for the pathological one — a single
    /// line holding a novel — and cuts at a prose boundary rather than mid
    /// sentence.
    pub max_chars: usize,
    /// How long to wait for the server before giving up on a check, in
    /// milliseconds.
    pub timeout_ms: u64,
}

impl Default for LanguageTool {
    fn default() -> Self {
        LanguageTool {
            enabled: true,
            server: "http://localhost:8010".to_string(),
            language: "auto".to_string(),
            preferred_variants: [
                "en-US", "de-DE", "pt-BR", "ca-ES", "es-ES", "fr-FR", "nl-NL", "it-IT",
                "pl-PL", "ru-RU", "sv-SE", "zh-CN",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
            mother_tongue: String::new(),
            picky: false,
            scopes: SCOPES.to_string(),
            skip_scopes: SKIP_SCOPES.to_string(),
            skipped_extensions: Vec::new(),
            ignored_words: Vec::new(),
            skipped_files: Vec::new(),
            disabled_rules: DISABLED_RULES.iter().map(|r| r.to_string()).collect(),
            enabled_rules: Vec::new(),
            disabled_categories: Vec::new(),
            enabled_categories: Vec::new(),
            enabled_only: false,
            username: String::new(),
            api_key: String::new(),
            delay_ms: 600,
            max_chars: 20_000,
            timeout_ms: 8_000,
        }
    }
}

impl LanguageTool {
    /// The template, then the user's file on top of it, then the two lists
    /// that are files of their own. A file that will not parse loses only
    /// itself.
    pub fn load() -> LanguageTool {
        let mut config: LanguageTool =
            super::jsonc::from_str(DEFAULT_LANGUAGE_TOOL).unwrap_or_default();
        let mut legacy = None;
        if let Some(path) = super::dir().map(|d| d.join(LANGUAGE_TOOL)) {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(user) = super::jsonc::from_str(&text) {
                    config = user;
                }
                // The two lists used to be entries in this file, and a folder
                // written before they moved still has them. Read out here
                // because the fields they land in are `skip`ped — serde will
                // not look at them — and adopted below only when the file they
                // moved to is not there yet, so this costs one parse of a
                // small file at startup and never overwrites what has moved.
                legacy = super::jsonc::from_str::<serde_json::Value>(&text).ok();
            }
        }
        config.ignored_words = adopt(IGNORED_WORDS, IGNORED_WORDS_DOC, &legacy, "ignored_words");
        config.skipped_files = adopt(SKIPPED_FILES, SKIPPED_FILES_DOC, &legacy, "skipped_files");
        config.clamped()
    }

    /// Writes the file. Called from a worker: everything in this module
    /// touches the filesystem. The two lists are not in it and are not written
    /// here — [`save_ignored_words`] and [`save_skipped_files`] are their own
    /// writes, so ignoring a word does not rewrite the settings and changing a
    /// setting does not rewrite the words.
    pub fn save(&self) -> Result<(), String> {
        let path = super::dir().map(|d| d.join(LANGUAGE_TOOL)).ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, self.to_jsonc()?).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn save_ignored_words(&self) -> Result<(), String> {
        save_list(IGNORED_WORDS, IGNORED_WORDS_DOC, &self.ignored_words)
    }

    pub fn save_skipped_files(&self) -> Result<(), String> {
        save_list(SKIPPED_FILES, SKIPPED_FILES_DOC, &self.skipped_files)
    }

    pub fn to_jsonc(&self) -> Result<String, String> {
        super::documented(self, DOCS)
    }

    pub fn clamped(mut self) -> LanguageTool {
        // Below a tenth of a second the "wait for a pause" is not a pause;
        // past a minute nobody would connect the squiggle to the sentence.
        self.delay_ms = self.delay_ms.clamp(100, 60_000);
        self.max_chars = self.max_chars.clamp(500, 200_000);
        self.timeout_ms = self.timeout_ms.clamp(500, 120_000);
        self.server = self.server.trim_end_matches('/').to_string();
        self
    }

    /// The URL a check is posted to.
    pub fn check_url(&self) -> String {
        format!("{}/v2/check", self.server)
    }

    /// Is this word one the user said to leave alone? Case-insensitively: a
    /// word ignored at the start of a sentence is the same word.
    pub fn ignores_word(&self, word: &str) -> bool {
        self.ignored_words
            .iter()
            .any(|w| w.eq_ignore_ascii_case(word))
    }

    /// Is this file one the user said to leave alone — this one by name, or
    /// its whole kind by extension?
    ///
    /// Both lists are short by construction (a person types them, one entry
    /// per click), so this is two walks of a handful of strings and is asked
    /// once per document rather than once per line.
    pub fn skips_file(&self, path: &std::path::Path) -> bool {
        if self.skips_extension(path) {
            return true;
        }
        let path = path.to_string_lossy();
        self.skipped_files.iter().any(|p| *p == path)
    }

    /// Is this file's *kind* switched off? The extension, or — for the files
    /// that have none worth the name — the whole file name, either of which
    /// may be written with or without a leading dot and in any case.
    pub fn skips_extension(&self, path: &std::path::Path) -> bool {
        if self.skipped_extensions.is_empty() {
            return false;
        }
        let extension = path.extension().map(|e| e.to_string_lossy());
        let name = path.file_name().map(|n| n.to_string_lossy());
        self.skipped_extensions.iter().any(|entry| {
            let entry = entry.trim().trim_start_matches('.');
            !entry.is_empty()
                && (extension.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(entry))
                    || name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(entry)))
        })
    }

    /// Stop checking this file, or start again: the one entry toggles, because
    /// the one button does.
    pub fn toggle_file(&mut self, path: &std::path::Path) {
        let path = path.to_string_lossy().into_owned();
        match self.skipped_files.iter().position(|p| *p == path) {
            Some(at) => {
                self.skipped_files.remove(at);
            }
            None => self.skipped_files.push(path),
        }
    }

    /// Nothing to check for: no selector, so the colourer never even looks.
    pub fn checks_nothing(&self) -> bool {
        self.scopes.trim().is_empty()
    }

    /// Is this term already one of the ones being skipped? Compared as it was
    /// written, because that is what "Disable Scope" put there.
    pub fn skips_scope(&self, scope: &str) -> bool {
        self.skip_scopes
            .split([',', '|'])
            .any(|term| term.trim() == scope.trim())
    }

    /// Add a term to `skip_scopes`, which is a selector rather than a list, so
    /// adding to it is a comma and the term.
    pub fn skip_scope(&mut self, scope: &str) {
        if self.skips_scope(scope) {
            return;
        }
        if !self.skip_scopes.trim().is_empty() {
            self.skip_scopes.push_str(", ");
        }
        self.skip_scopes.push_str(scope.trim());
    }
}

/// Every entry, in the order the file lists them, and the line each gets above
/// it. Checked against the struct by a test — a setting nobody described is a
/// setting nobody will touch.
pub const DOCS: &[(&str, &str)] = &[
    ("enabled", "Whether the spelling and grammar checker runs at all. The editor's context menu toggles this, and the toggle writes it back here."),
    ("server", "The LanguageTool server to ask: nothing is installed and nothing is started, this is a service you run. \"http://localhost:8010\" is the port the usual container publishes; the standalone jar defaults to 8081. A public instance works too (\"https://api.languagetool.org\"), at the cost of sending your text there."),
    ("language", "What the prose is in: \"auto\", or a code like \"en-US\", \"en-GB\", \"de-DE\", \"es\", \"fr\", \"pt-BR\", \"it\", \"nl\", \"pl\", \"ru\", \"uk\", \"ca-ES\", \"sv\", \"da\", \"ja-JP\", \"zh-CN\"."),
    ("preferred_variants", "Which variant \"auto\" settles on for a language that has several. Only read when language is \"auto\", and it is an error to name two variants of one language. Add or remove freely: \"en-US\", \"en-GB\", \"en-AU\", \"en-CA\", \"en-NZ\", \"en-ZA\", \"de-DE\", \"de-AT\", \"de-CH\", \"pt-BR\", \"pt-PT\", \"pt-AO\", \"pt-MZ\", \"ca-ES\", \"ca-ES-valencia\", \"nl-NL\", \"nl-BE\"."),
    ("mother_tongue", "Your first language, so the server can look for the mistakes its speakers make in the language you are writing: \"es\", \"de\", \"fr\", \"pt\", \"it\", \"nl\", \"pl\", \"ru\", \"uk\", \"ca\", \"zh\", \"ja\"… Empty for nobody in particular."),
    ("picky", "Ask for the rules that are off by default because they are opinionated: style, typography, a comma on this side of a clause. More suggestions, more of them arguable."),
    ("scopes", "Where prose lives, as one scope selector — the same thing a colour scheme writes, terms divided by commas and \" - \" to exclude: \"comment\" is every language's comments, \"string.quoted\" their string literals, \"text.html.markdown\" a markdown file. Everything else in the file is sent as markup — it holds the offsets apart and the server does not read it — so a comment inside a function is checked and the function is not. Empty checks nothing, and then the colourer does not even look."),
    ("skip_scopes", "What is not prose even when the selector above covers it, written the same way: a fenced code block is inside the markdown that says the file is prose, and a URL is not a sentence. This one wins, and \"Disable Scope\" in a report adds to it."),
    ("skipped_extensions", "Kinds of file never checked, by extension without the dot (\"json\", \"lock\", \"svg\") or by whole name for the ones without an extension (\"CHANGELOG\"). Matched without regard to case. This is the whole kind, wherever it is; one file by name goes in session/language-tool.json, which \"Disable File\" writes."),
    ("disabled_rules", "Rules never to hear from again, by id. What ships here is the set that is about prose on a page and wrong about a file of code: a comment does not start with a capital or end with a full stop, \"->\" is an operator and not an arrow, \"3x4\" is a size, \"id\" is a field name, two spaces are a column somebody aligned, and an unpaired bracket in a comment is code being talked about. Delete a line to hear from that rule again; \"Disable Rule\" in a report adds one. Spelling is \"MORFOLOGIK_RULE_EN_US\", if you ever want it off."),
    ("enabled_rules", "Rules to switch on that the server leaves off, by the same ids."),
    ("disabled_categories", "Whole categories to silence: \"TYPOS\", \"CASING\", \"PUNCTUATION\", \"TYPOGRAPHY\", \"REDUNDANCY\", \"STYLE\", \"COLLOQUIALISMS\", \"CONFUSED_WORDS\", \"SEMANTICS\", \"MISC\"."),
    ("enabled_categories", "Whole categories to switch on, by the same names."),
    ("enabled_only", "Run only what enabled_rules and enabled_categories name, and nothing else. A way to use the checker for one thing — say, repeated words — and hear about nothing else."),
    ("username", "Account name, when the server is a premium one. Empty otherwise."),
    ("api_key", "The key that goes with it. Empty otherwise."),
    ("delay_ms", "How long typing has to stop before a check goes out. A check is a round trip to a server, so one per keystroke would be a request per keystroke and an answer about text that has already changed."),
    ("max_chars", "The most text sent in one check. What is on screen is far below this in any ordinary file; the ceiling is for the pathological one, and it cuts at a prose boundary rather than mid sentence."),
    ("timeout_ms", "How long to wait for the server before giving up on a check."),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_is_documented() {
        crate::user::assert_documented(&LanguageTool::default(), DOCS);
    }

    /// The template *is* the defaults, written by the same function that
    /// writes the user's copy.
    #[test]
    fn the_template_is_what_we_would_write() {
        crate::user::expect_asset(
            "assets/settings/language-tool.json",
            DEFAULT_LANGUAGE_TOOL,
            &LanguageTool::default().to_jsonc().unwrap(),
        );
    }

    #[test]
    fn the_template_parses_into_the_defaults() {
        let from_template: LanguageTool = crate::user::jsonc::from_str(DEFAULT_LANGUAGE_TOOL).unwrap();
        assert_eq!(from_template, LanguageTool::default());
    }

    /// The two lists ship as the empty file the editor would write, so a fresh
    /// folder is handed the same thing a used one holds — a line saying what
    /// the file is, and nothing in it yet.
    #[test]
    fn the_list_templates_are_what_we_would_write() {
        crate::user::expect_asset(
            "assets/settings/language-tool-ignore.json",
            DEFAULT_IGNORED_WORDS,
            &list_json(IGNORED_WORDS_DOC, &[]).unwrap(),
        );
        crate::user::expect_asset(
            "assets/session/language-tool.json",
            DEFAULT_SKIPPED_FILES,
            &list_json(SKIPPED_FILES_DOC, &[]).unwrap(),
        );
    }

    /// One word per line, and the file still parses as the list it is.
    #[test]
    fn a_list_is_written_one_entry_per_line() {
        let words = ["egui".to_string(), "rope\"y".to_string()];
        let text = list_json(IGNORED_WORDS_DOC, &words).unwrap();
        assert_eq!(text.lines().filter(|l| l.starts_with("  ")).count(), 2);
        let back: Vec<String> = crate::user::jsonc::from_str(&text).unwrap();
        assert_eq!(back, words);
    }

    /// Neither list is written into `language-tool.json` any more — they are
    /// files of their own, and a settings file that grew a thousand words is
    /// exactly what the split was for.
    #[test]
    fn the_lists_are_not_in_the_settings_file() {
        let config = LanguageTool {
            ignored_words: vec!["egui".to_string()],
            skipped_files: vec!["/tmp/notes.md".to_string()],
            ..LanguageTool::default()
        };
        let text = config.to_jsonc().unwrap();
        assert!(!text.contains("ignored_words"), "{text}");
        assert!(!text.contains("skipped_files"), "{text}");
    }

    /// A kind of file switched off is switched off wherever it is, with or
    /// without the dot, whatever the case — and a file with no extension is
    /// named whole.
    #[test]
    fn an_extension_switches_off_the_whole_kind() {
        let config = LanguageTool {
            skipped_extensions: vec!["json".to_string(), ".LOCK".to_string(), "CHANGELOG".to_string()],
            ..LanguageTool::default()
        };
        assert!(config.skips_file(std::path::Path::new("/p/tsconfig.json")));
        assert!(config.skips_file(std::path::Path::new("/p/Cargo.lock")));
        assert!(config.skips_file(std::path::Path::new("/p/CHANGELOG")));
        assert!(!config.skips_file(std::path::Path::new("/p/notes.md")));
        // And an empty list is not a list that matches everything.
        assert!(!LanguageTool::default().skips_file(std::path::Path::new("/p/x.json")));
    }

    #[test]
    fn missing_entries_fall_back_to_defaults() {
        let config: LanguageTool = serde_json::from_str(r#"{ "picky": true }"#).unwrap();
        assert!(config.picky);
        assert_eq!(config.server, LanguageTool::default().server);
    }

    /// A folder written before the scopes were one selector still means what
    /// it said: the terms are joined by the comma that divides them.
    #[test]
    fn a_list_of_scopes_still_reads_as_a_selector() {
        let config: LanguageTool =
            serde_json::from_str(r#"{ "scopes": ["comment", "text.html.markdown"] }"#).unwrap();
        assert_eq!(config.scopes, "comment, text.html.markdown");
    }

    /// "Disable Scope" appends a term rather than pushing to a list, and
    /// never appends one that is already there.
    #[test]
    fn skipping_a_scope_appends_one_term() {
        let mut config = LanguageTool {
            skip_scopes: String::new(),
            ..LanguageTool::default()
        };
        config.skip_scope("markup.raw");
        config.skip_scope("markup.raw");
        config.skip_scope("comment.line");
        assert_eq!(config.skip_scopes, "markup.raw, comment.line");
        assert!(config.skips_scope("comment.line"));
    }

    /// A trailing slash on the server is the one typo that would otherwise
    /// produce `//v2/check` and a 404 nobody can read.
    #[test]
    fn the_server_url_is_tidied() {
        let config = LanguageTool {
            server: "http://localhost:8010/".to_string(),
            ..LanguageTool::default()
        }
        .clamped();
        assert_eq!(config.check_url(), "http://localhost:8010/v2/check");
    }
}
