//! `lsp.json`: what the language server is asked, and how its answers are
//! shown.
//!
//! A file of its own because the questions are its own. Which server runs for
//! which language is worked out from what is installed (`workers::lsp`), and
//! everything a person might want to say about the *asking* was scattered:
//! how long the pointer has to rest before a word is asked about, whether the
//! code in an answer is run through that language's formatter, and how wide it
//! is told to make it. None of those are about how the editor behaves — they
//! are about one thing the editor talks to.
//!
//! The hover delay in particular used to be shared with the prose checker's
//! report, which was a mistake twice over: the report is a click now and has
//! no wait at all, and even when it did, one number for two different boxes
//! meant neither could be tuned without moving the other.
//!
//! Like every other file in the user folder it is JSON with comments, and the
//! template is produced by [`crate::user::documented`] so that the line above
//! each entry saying what it does cannot drift from the code. The editor never
//! writes this one — nothing in it is changed by a chord or a menu — so what
//! is on disk is only ever what the user typed there.

use serde::{Deserialize, Serialize};

pub const LSP: &str = "settings/lsp.json";
pub const DEFAULT_LSP: &str = include_str!("../../assets/settings/lsp.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Lsp {
    /// How long the pointer has to rest on a word before the server is asked
    /// what it is, in milliseconds. `0` turns the hover off and nothing else
    /// changes: the chord still asks.
    ///
    /// A hover is a round trip to another process, so this is the difference
    /// between asking about the word you stopped on and asking about every
    /// word you passed over on the way there.
    pub hover_delay_ms: u64,
    /// How long the caret has to sit in a name before the server is asked
    /// where else in the file that name is used, in milliseconds. `0` turns
    /// the underlines off entirely.
    ///
    /// Shorter than the hover on purpose: nothing opens, nothing covers the
    /// text, and what appears is a dim line under the other places the thing
    /// you are standing in appears. Long enough, still, that walking the caret
    /// through a line with the arrow keys asks about the word you stopped in
    /// rather than every word you passed through.
    pub occurrence_delay_ms: u64,
    /// Whether a list of what could be typed opens on its own while you type,
    /// rather than only when it is asked for by name.
    ///
    /// Off does not take anything away: the chord still opens the list, and
    /// everything about it works the same. What it turns off is the *asking* —
    /// a round trip on the character that starts a word, and another on every
    /// character the server calls a trigger.
    pub complete_while_typing: bool,
    /// How many characters of a word have to be typed before that list opens
    /// on its own. The characters the server asked to be told about — `.`,
    /// `::` — ignore this and open it at once, which is the point of their
    /// being triggers.
    ///
    /// Below two, a list opens on the first letter of every word in every
    /// comment; much above three it opens once the word is nearly typed, which
    /// is after it would have been any use.
    pub complete_after_chars: usize,
    /// Whether the code in an answer is run through the formatter that
    /// language already has (rustfmt, black, prettier, gofmt…), so a signature
    /// written as one enormous line arrives broken into lines that fit.
    /// Nothing is installed; a language with no formatter on this machine is
    /// left alone.
    pub format_code: bool,
    /// Columns code in an answer is broken to — what the formatter is told to
    /// fit into, and what the popup breaks the lines it did not reach to.
    pub popup_code_width: usize,
    /// How long a question may go unanswered before the editor says so, in
    /// milliseconds. `0` waits forever.
    ///
    /// A server that stops answering is the one failure that used to be
    /// invisible: nothing dies, nothing is reported, and the status line says
    /// "hover…" until something else overwrites it. After this the question is
    /// given up on, and a server that has left three in a row unanswered is
    /// treated as wedged — killed and started again, with the open files
    /// announced to its replacement.
    ///
    /// Generous by default: a cold rust-analyzer indexing a large project
    /// really does take that long to say anything.
    pub answer_timeout_ms: u64,
    /// Megabytes a server that takes an opinion about its own memory may use,
    /// told to it at startup. `0` leaves every one of them to decide for
    /// itself.
    ///
    /// One number for all of them rather than one per language: it is the
    /// answer to "how much of this machine may a language server have", which
    /// is a fact about the machine and not about TypeScript. Only tsserver
    /// asks so far — left to itself on a big enough project it decides to use
    /// everything and node aborts, a crash this editor has actually seen, and
    /// the reason the files are now put back on the replacement — but a server
    /// added later that has the same knob is told the same number, with no new
    /// setting for the user to find.
    pub memory_mb: usize,
}

impl Default for Lsp {
    fn default() -> Lsp {
        Lsp {
            hover_delay_ms: 450,
            occurrence_delay_ms: 250,
            complete_while_typing: true,
            complete_after_chars: 2,
            format_code: true,
            popup_code_width: 60,
            answer_timeout_ms: 30_000,
            memory_mb: 8192,
        }
    }
}

impl Lsp {
    /// The template, then the user's file on top of it. A file that will not
    /// parse loses only itself.
    pub fn load() -> Lsp {
        let mut config: Lsp = super::jsonc::from_str(DEFAULT_LSP).unwrap_or_default();
        if let Some(path) = super::lsp_path() {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(user) = super::jsonc::from_str(&text) {
                    config = user;
                }
            }
        }
        config.clamped()
    }

    /// The file as the user reads it. Only the test below calls it: nothing
    /// here is changed by a chord or a menu, so the editor never writes this
    /// file — but the template still has to be what these defaults and these
    /// lines would produce, or the documentation shipped in it could drift
    /// away from the code it describes.
    #[cfg(test)]
    pub fn to_jsonc(&self) -> Result<String, String> {
        super::documented(self, DOCS)
    }

    pub fn clamped(mut self) -> Lsp {
        // Below a tenth of a second a hover fires while the pointer is still
        // travelling; past a few seconds nobody waits for it. `0` is a real
        // answer — "never" — so it is the one value the floor does not lift.
        if self.hover_delay_ms > 0 {
            self.hover_delay_ms = self.hover_delay_ms.clamp(100, 5_000);
        }
        // The same reasoning as the hover's, and the same `0`: below a tenth
        // of a second it fires while the caret is still travelling.
        if self.occurrence_delay_ms > 0 {
            self.occurrence_delay_ms = self.occurrence_delay_ms.clamp(100, 5_000);
        }
        // A list that opens on nothing typed at all is every name in the
        // project over the top of the file; past a handful the word is
        // finished before it appears.
        self.complete_after_chars = self.complete_after_chars.clamp(1, 8);
        // Narrower than this a formatter produces a column of fragments.
        self.popup_code_width = self.popup_code_width.clamp(20, 400);
        // A second is not enough for a server that is still indexing, and past
        // a few minutes nobody is still waiting for the answer. `0` is a real
        // answer — "wait for ever" — so the floor leaves it alone.
        if self.answer_timeout_ms > 0 {
            self.answer_timeout_ms = self.answer_timeout_ms.clamp(1_000, 300_000);
        }
        // Below half a gigabyte tsserver cannot hold a project of any size; a
        // ceiling nobody's machine has is not a limit. `0` is "say nothing".
        if self.memory_mb > 0 {
            self.memory_mb = self.memory_mb.clamp(512, 32_768);
        }
        self
    }
}

/// Every entry, in the order the file lists them, and the one line each gets
/// above it. Checked against the struct by a test, so a setting nobody
/// described does not get past `cargo test`. Read only there, for the reason
/// `to_jsonc` gives.
#[cfg(test)]
pub const DOCS: &[(&str, &str)] = &[
    ("hover_delay_ms", "How long the pointer rests on a word before the language server is asked what it is. 0 turns the hover off; the chord still asks."),
    ("occurrence_delay_ms", "How long the caret sits in a name before the server is asked where else in the file that name is used, and those places are underlined. 0 turns the underlines off."),
    ("complete_while_typing", "Open the list of what could be typed here as you type, rather than only when it is asked for. Off leaves the chord working and only stops the asking."),
    ("complete_after_chars", "How many characters of a word are typed before that list opens on its own. The characters the server names as triggers — a dot, Rust's ::, a quote in a path — open it at once whatever this says."),
    ("format_code", "Run code in an answer through that language's own formatter, so a signature written as one huge line arrives wrapped."),
    ("popup_code_width", "How many columns code in an answer is broken to. It is what that formatter is told to fit into, and what the popup itself breaks the lines it did not reach to — a language with no formatter installed, or a fragment it refused. Prose is never broken here: a paragraph is one line and the popup wraps it at whatever width the box came to, so the two are read the way each wants to be."),
    ("answer_timeout_ms", "How long a question may go unanswered before the editor gives up on it. Three in a row and the server is treated as wedged, killed, and started again. 0 waits forever."),
    ("memory_mb", "Megabytes a language server that takes an opinion about its own memory is allowed, told to it at startup. Only tsserver asks so far — left to itself it runs out of node's heap on a big project and aborts — and any other server with the same knob is told the same number. 0 says nothing and lets each decide."),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_is_documented() {
        super::super::assert_documented(&Lsp::default(), DOCS);
    }

    /// The template *is* the defaults, written by the same function that would
    /// write the user's file.
    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/settings/lsp.json",
            DEFAULT_LSP,
            &Lsp::default().to_jsonc().unwrap(),
        );
    }

    #[test]
    fn nonsense_values_are_clamped_not_obeyed() {
        let config: Lsp =
            serde_json::from_str(r#"{ "hover_delay_ms": 9, "popup_code_width": 4 }"#).unwrap();
        let config = config.clamped();
        assert_eq!(config.hover_delay_ms, 100);
        assert_eq!(config.popup_code_width, 20);
        // Off is off, not "as fast as allowed".
        let off: Lsp = serde_json::from_str(r#"{ "hover_delay_ms": 0 }"#).unwrap();
        assert_eq!(off.clamped().hover_delay_ms, 0);
    }
}
