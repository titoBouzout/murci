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
    /// Words the checker is to accept. "Ignore Word" adds to it.
    pub ignored_words: Vec<String>,
    /// Files never to check, by path. "Disable File" in a report adds to it —
    /// there is always a file that is prose to a syntax and noise to a person.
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
    /// How long the pointer has to rest on a word before that word is asked
    /// about, in milliseconds: this file's report where the word carries a
    /// mark, and the language server for what the word is. `0` turns both off,
    /// and nothing else changes: the chords still work.
    ///
    /// Here rather than in `settings.json` because it is one wait and not two.
    /// The pointer resting on a word is a single gesture, and the report and
    /// the hover are two answers to it — split across two files they would be
    /// two numbers somebody would eventually set apart, and then a word with a
    /// mark under it would answer twice, a moment apart, in two boxes.
    pub hover_delay_ms: u64,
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
            hover_delay_ms: 450,
        }
    }
}

impl LanguageTool {
    /// The template, then the user's file on top of it. A file that will not
    /// parse loses only itself.
    pub fn load() -> LanguageTool {
        let mut config: LanguageTool =
            super::jsonc::from_str(DEFAULT_LANGUAGE_TOOL).unwrap_or_default();
        if let Some(path) = super::dir().map(|d| d.join(LANGUAGE_TOOL)) {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(user) = super::jsonc::from_str(&text) {
                    config = user;
                }
            }
        }
        config.clamped()
    }

    /// Writes the file. Called from a worker: everything in this module
    /// touches the filesystem.
    pub fn save(&self) -> Result<(), String> {
        let path = super::dir().map(|d| d.join(LANGUAGE_TOOL)).ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&path, self.to_jsonc()?).map_err(|e| format!("{}: {e}", path.display()))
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
        // Below a tenth of a second a hover fires while the pointer is still
        // travelling; past a few seconds nobody waits for it. `0` is a real
        // answer — "never" — so it is the one value the floor does not lift.
        if self.hover_delay_ms > 0 {
            self.hover_delay_ms = self.hover_delay_ms.clamp(100, 5_000);
        }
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

    /// Is this file one the user said to leave alone? Compared as the path it
    /// was added as, which is the canonical one every document carries.
    pub fn skips_file(&self, path: &std::path::Path) -> bool {
        let path = path.to_string_lossy();
        self.skipped_files.iter().any(|p| *p == path)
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
    ("ignored_words", "Words the checker accepts. \"Ignore Word\" in the editor's menu adds to it. Matched without regard to case, so a word ignored mid-sentence is ignored at the start of one."),
    ("skipped_files", "Files never checked, by path. \"Disable File\" in a report adds one, and the editor's menu takes it away again — there is always a file a syntax calls prose and a person calls noise."),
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
    ("hover_delay_ms", "How long the pointer rests on a word before it is asked about: this file's report, where the word carries a mark, and the language server, for what the word is. One wait, because the pointer resting on a word is one gesture. 0 turns both off; the chords still work."),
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
