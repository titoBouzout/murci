//! Patterns in Sublime's definitions that a backtracking engine cannot answer
//! in time, rewritten as the build stages them into ones that match the same
//! text without the blow-up.
//!
//! Each one costs tens of milliseconds on one ordinary line, and worse, its
//! cost is the engine's retry limit: past it the search gives up and answers
//! "no match", so the colouring is wrong as well as late. A row is only here
//! with a line that showed it, and the rewrite leaves the set of lines the
//! pattern matches unchanged; `make conformance` is what says it did.
//!
//! Kept to the editor on purpose: upstream ships the definitions as they are.
//! Compiled into `build.rs` (`#[path]`) and into the tests, which check that
//! each row still finds its text in the committed `.syntaxes/`, so a row upstream
//! rewrote under it fails a test instead of quietly no longer applying.

use std::borrow::Cow;

/// One rewrite: in `file`, under the staged Packages folder, `was` becomes `now`.
pub struct Untangle {
    pub file: &'static str,
    pub was: &'static str,
    pub now: &'static str,
}

pub const UNTANGLE: &[Untangle] = &[
    // `{{identifier}}` inside a `+` is `(\w+)+`: a long name such as
    // `impl ApplicationPreferences {` can be split into words every way there
    // is before failing, ~50 ms. A split never helps a match, so the words are
    // taken whole, possessively.
    Untangle {
        file: "Rust/Rust.sublime-syntax",
        was: r"    - match: '(?=\s*(?:::|!?{{identifier}}|\$|<)+(<.*?>)?\s+for\s+)'",
        now: r"    - match: '(?=\s*(?:::|!?(?:(?:r\#)?[[:alpha:]][_[:alnum:]]*+|_[_[:alnum:]]++\b)|\$|<)+(<.*?>)?\s+for\s+)'",
    },
    // `\\.` and the class beside it both take a backslash, so a line of escapes
    // such as `\!\"\#…\|` has two readings per escape and gives up at the retry
    // limit, ~40 ms. The class already takes a backslash and whatever follows it
    // when that is in the class too, so the escape only has to answer for the rest.
    Untangle {
        file: "Markdown/Markdown.sublime-syntax",
        was: r"  balance_square_brackets_in_emphasis: |-
    (?x:
      \\.                # maybe escaped character (be lazy)
    | [^\[\]`_*]         # anything that isn't a square bracket, backtick or emphasis
    | {{backticks}}      # inline code
    | \[ (?:             # nested square brackets (one level deep)
        \\.              #  maybe escaped character (be lazy)
      | [^\[\]`_*]       #  anything that isn't a square bracket, backtick or emphasis",
        now: r"  balance_square_brackets_in_emphasis: |-
    (?x:
      \\[\[\]`_*]        # maybe escaped character (be lazy)
    | [^\[\]`_*]         # anything that isn't a square bracket, backtick or emphasis
    | {{backticks}}      # inline code
    | \[ (?:             # nested square brackets (one level deep)
        \\[\[\]`_*]      #  maybe escaped character (be lazy)
      | [^\[\]`_*]       #  anything that isn't a square bracket, backtick or emphasis",
    },
    Untangle {
        file: "Markdown/Markdown.sublime-syntax",
        was: r"  balance_square_brackets_in_table_cells: |-
    (?x:
      \\.                # maybe escaped character (be lazy)
    | [^\[\]`|]          # anything that isn't a square bracket, backtick or table cell separator
    | {{backticks}}      # inline code
    | \[ (?:             # nested square brackets (one level deep)
        \\.              #  maybe escaped character (be lazy)",
        now: r"  balance_square_brackets_in_table_cells: |-
    (?x:
      \\[\[\]`|]         # maybe escaped character (be lazy)
    | [^\[\]`|]          # anything that isn't a square bracket, backtick or table cell separator
    | {{backticks}}      # inline code
    | \[ (?:             # nested square brackets (one level deep)
        \\[\[\]`|]       #  maybe escaped character (be lazy)",
    },
];

/// `text`, the definition at `file`, with its rows applied, and how many of
/// them found their text.
pub fn untangle<'a>(file: &str, text: &'a str) -> (Cow<'a, str>, usize) {
    let mut text = Cow::Borrowed(text);
    let mut applied = 0;
    for row in UNTANGLE.iter().filter(|row| row.file == file) {
        if text.matches(row.was).count() == 1 {
            text = Cow::Owned(text.replacen(row.was, row.now, 1));
            applied += 1;
        }
    }
    (text, applied)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each row against the committed definitions: found exactly once, and the
    /// result still a definition that loads.
    #[test]
    fn every_untangle_row_still_finds_its_text() {
        let packages = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".syntaxes/Packages");
        for row in UNTANGLE {
            let text = std::fs::read_to_string(packages.join(row.file)).expect(row.file);
            assert_eq!(text.matches(row.was).count(), 1, "{}: {}", row.file, row.was);
        }
        let mut files: Vec<_> = UNTANGLE.iter().map(|row| row.file).collect();
        files.dedup();
        for file in files {
            let text = std::fs::read_to_string(packages.join(file)).expect(file);
            let (text, applied) = untangle(file, &text);
            assert_eq!(applied, UNTANGLE.iter().filter(|row| row.file == file).count());
            syntect::parsing::SyntaxDefinition::load_from_str(&text, Some(file))
                .unwrap_or_else(|e| panic!("{file}: {e:?}"));
        }
    }
}
