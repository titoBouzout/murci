//! `settings/find.json`: what a search leaves out, and how much it shows.
//!
//! Finding a file by name, or text in files, is a walk of the project, and a
//! project is not only the user's own files: `node_modules`, `target`, `dist`
//! and the rest are thousands of paths that answer to any query and bury the
//! handful that were being looked for. This file is the list of names those
//! folders go by, and both walks read it.
//!
//! **Empty by default.** What a repository's `.gitignore` names is walked past
//! already, and that is most of it; this list is for what git keeps and a
//! search should not.
//!
//! Nothing in it is changed by a chord or a menu; the settings window is the
//! one place the editor writes it, and then it writes exactly what that window
//! said.

use serde::{Deserialize, Serialize};

pub const FIND: &str = "settings/find.json";
pub const DEFAULT_FIND: &str = include_str!("../../assets/settings/find.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Find {
    /// Names both searches walk past, folder and file alike.
    pub ignore: Vec<String>,
    /// Whether a find in files starts with what is selected.
    pub find_selection: bool,
    /// Lines shown above and below each match in a find in files.
    pub context_lines: usize,
    /// Whether text on lines nobody wrote by hand is looked in too: minified
    /// files, and a very long line of any other.
    pub search_minified: bool,
    /// The bytes a file has to be over to be taken for minified.
    pub minified_file_size: usize,
    /// And the bytes its average line has to be over.
    pub minified_line_length: usize,
    /// The bytes past which a line of any other file is left out.
    pub long_line_length: usize,
}

impl Default for Find {
    fn default() -> Find {
        Find {
            ignore: Vec::new(),
            find_selection: true,
            context_lines: 2,
            search_minified: false,
            minified_file_size: 10_000,
            minified_line_length: super::lsp::GENERATED_LINE,
            long_line_length: 10_000,
        }
    }
}

/// The least and the most each size may be; the settings page offers the same.
/// Lower than these and code somebody wrote is left out.
pub const FILE_SIZES: std::ops::RangeInclusive<usize> = 0..=10_000_000;
pub const AVERAGE_LINES: std::ops::RangeInclusive<usize> = 200..=100_000;
pub const LONG_LINES: std::ops::RangeInclusive<usize> = 500..=10_000_000;

/// What text is too long to be shown, in bytes: a results tab holds a match's
/// whole line.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    file_size: usize,
    average_line: usize,
    line: usize,
}

impl Limits {
    /// Whether a file is minified: long lines are what it is made of. A small
    /// one is let through, since a paragraph is a line too.
    pub fn is_minified(self, text: &ropey::Rope) -> bool {
        text.len_bytes() > self.file_size && super::lsp::average_line(text) > self.average_line
    }

    pub fn is_long(self, line: ropey::RopeSlice) -> bool {
        line.len_bytes() > self.line
    }
}

/// The most context a match is shown with; the settings page offers the same.
pub const MAX_CONTEXT: usize = 20;

impl Find {
    pub fn load(last: &Find) -> (Find, Vec<String>) {
        let (read, errors) = super::read_answers::<Find>(FIND, super::find_settings_path(), last);
        (read, errors)
    }

    /// Does this name go by one of them?
    ///
    /// Matched against the *name* — the last part of the path — so `dist` is
    /// every `dist` under the folder being searched rather than one particular
    /// one, which is what somebody typing `dist` into a list means. A `*` in
    /// the pattern stands for any run of characters, and is the whole of the
    /// glob there is: patterns here are names, and a name is not a path.
    pub fn skips(&self, name: &str) -> bool {
        self.ignore.iter().any(|pattern| matches(pattern, name))
    }

    /// Only numbers there is an answer to.
    pub fn clamped(mut self) -> Find {
        let within = |size: usize, range: std::ops::RangeInclusive<usize>| size.clamp(*range.start(), *range.end());
        self.context_lines = self.context_lines.min(MAX_CONTEXT);
        self.minified_file_size = within(self.minified_file_size, FILE_SIZES);
        self.minified_line_length = within(self.minified_line_length, AVERAGE_LINES);
        self.long_line_length = within(self.long_line_length, LONG_LINES);
        self
    }

    pub fn context(&self) -> usize {
        self.clone().clamped().context_lines
    }

    /// `None` where everything is shown: as a search says, or as this does.
    pub fn limits(&self, search_minified: Option<bool>) -> Option<Limits> {
        (!search_minified.unwrap_or(self.search_minified)).then(|| {
            let within = self.clone().clamped();
            Limits { file_size: within.minified_file_size, average_line: within.minified_line_length, line: within.long_line_length }
        })
    }
}

/// `*` stands for anything, including nothing; everything else is itself.
///
/// Walked rather than compiled: a handful of patterns are asked about every
/// entry of a walk, and a regex per entry — or a regex cache keyed by a string
/// — costs more than this does.
pub(super) fn matches(pattern: &str, name: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    // The two ends are where they say they are; what is between them may be
    // found at its first place, since that leaves the most for the rest.
    let (middle, tail) = rest.rsplit_once('*').unwrap_or(("", rest));
    let Some(mut left) = name.strip_prefix(head).and_then(|left| left.strip_suffix(tail)) else {
        return false;
    };
    middle.split('*').all(|part| match left.find(part) {
        Some(at) => {
            left = &left[at + part.len()..];
            true
        }
        None => false,
    })
}

impl Find {
    /// Write it back, from a worker. See `lsp::Lsp::save`.
    pub fn save(&self) -> Result<String, String> {
        super::save_answers(FIND, super::find_settings_path(), self, &Find::default(), DOCS, |text| {
            super::answers_in::<Find>(FIND, text, &Find::default()).0
        })
    }
}

/// Every entry, and the line above it. Read by the settings window as well as
/// by the test below.
pub const DOCS: &[(&str, &str)] = &[
    (
        "ignore",
        "Files and folders to leave out of Find in Files and Find Files Named, by name rather than path: \"node_modules\", \"dist\", \".git\". `*` matches anything. What .gitignore names is left out too. A search can say otherwise, and always looks in the folder it is asked of.",
    ),
    (
        "find_selection",
        "Start Find in Files with the selected text. A selection of several lines is not used.",
    ),
    (
        "context_lines",
        "Lines shown above and below each match in a Find in Files tab. They can be edited and saved like the matches.",
    ),
    (
        "search_minified",
        "Include minified files and very long lines in Find in Files. Each match shows its whole line, which can be the entire file. Off, they are left out of the results and of Replace All, and the status line says how many there were.",
    ),
    (
        "minified_file_size",
        "Smallest size of a file treated as minified, in bytes.",
    ),
    (
        "minified_line_length",
        "Average line length such a file must also have, in bytes.",
    ),
    (
        "long_line_length",
        "Length at which a single line in any other file is left out, in bytes.",
    ),
];

/// Where the settings window puts a heading in this file.
pub const SECTIONS: &[(&str, &str)] = &[
    ("ignore", "Ignored Files"),
    ("find_selection", "Search"),
    ("context_lines", "Results"),
    ("search_minified", "Minified Files"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pattern_ends_where_the_name_does() {
        for (pattern, name) in [
            ("*.log", "app.log.log"), ("*s", "tests"), ("*.o", "x.orig.o"), ("a*b*c", "a-b-b-c"), ("*", ""), ("a*", "a"),
        ] {
            assert!(matches(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in [("*.log", "app.log.txt"), ("a*a", "a"), ("a*b*c", "acb"), ("dist", "distant")] {
            assert!(!matches(pattern, name), "{pattern} {name}");
        }
    }

    #[test]
    fn every_heading_names_an_entry() {
        super::super::assert_sections(DOCS, SECTIONS);
    }

    #[test]
    fn every_entry_is_documented() {
        super::super::assert_documented(&Find::default(), DOCS);
    }

    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/settings/find.json",
            DEFAULT_FIND,
            &crate::user::documented(&Find::default(), DOCS).unwrap(),
        );
    }

    /// The list adds nothing of its own until somebody writes in it.
    #[test]
    fn an_empty_list_skips_nothing() {
        let find = Find::default();
        assert!(!find.skips("node_modules"));
        assert!(!find.skips(".git"));
    }

    #[test]
    fn a_file_is_minified_by_its_lines_and_not_by_one_of_them() {
        let limits = Find::default().limits(None).unwrap();
        let is_minified = |text: &ropey::Rope| limits.is_minified(text);
        let lines = |n: usize, len: usize| ropey::Rope::from_str(&format!("{}\n", "x".repeat(len)).repeat(n));
        assert!(is_minified(&lines(1, 50_000)));
        assert!(is_minified(&lines(4, 9_000)));
        assert!(!is_minified(&lines(1, 3_000)), "a paragraph");
        assert!(!is_minified(&lines(3_000, 45)));
        assert!(!is_minified(&ropey::Rope::new()));
        let mut code = "y".repeat(50_000);
        code.push('\n');
        code.push_str(&"let x = 1;\n".repeat(2_000));
        assert!(!is_minified(&ropey::Rope::from_str(&code)));
        let own = Find { minified_file_size: 60_000, long_line_length: 0, ..Find::default() }.limits(None).unwrap();
        assert!(!own.is_minified(&lines(1, 50_000)));
        assert!(!own.is_long(ropey::Rope::from_str("let x = 1;").slice(..)), "held to what makes sense");
        assert!(Find { search_minified: true, ..Find::default() }.limits(None).is_none());
    }

    #[test]
    fn a_name_is_a_name_and_a_star_is_anything() {
        let find = Find {
            ignore: vec![
                "node_modules".into(),
                "*.min.js".into(),
                "build*".into(),
            ],
            ..Find::default()
        };
        assert!(find.skips("node_modules"));
        assert!(!find.skips("node_modules_of_mine"), "a name is the whole name");
        assert!(!find.skips("my_node_modules"));
        assert!(find.skips("jquery.min.js"));
        assert!(!find.skips("min.js.rs"));
        assert!(find.skips("build"));
        assert!(find.skips("buildings"));
        assert!(!find.skips("rebuild"));
    }
}
