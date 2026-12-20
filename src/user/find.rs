//! `settings/find.json`: what a search leaves out, and how much it shows.
//!
//! Finding a file by name, or text in files, is a walk of the project, and a
//! project is not only the user's own files: `node_modules`, `target`, `dist`
//! and the rest are thousands of paths that answer to any query and bury the
//! handful that were being looked for. This file is the list of names those
//! folders go by, and both walks read it.
//!
//! **Empty by default, on purpose.** A search that quietly skipped somewhere
//! would be a search whose answer cannot be trusted — "it is not in the
//! project" and "it is somewhere I was told not to look" would read the same.
//! So nothing is left out until the user says what to leave out, and the shelf
//! says when something was.
//!
//! Nothing in it is changed by a chord or a menu; the settings window is the
//! one place the editor writes it, and then it writes exactly what that window
//! said.

use serde::{Deserialize, Serialize};

pub const FIND: &str = "settings/find.json";
pub const DEFAULT_FIND: &str = include_str!("../../assets/settings/find.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Find {
    /// Names both searches walk past, folder and file alike.
    pub ignore: Vec<String>,
    /// Lines shown above and below each match in a find in files.
    pub context_lines: usize,
}

/// The most context a match is shown with; the settings page offers the same.
pub const MAX_CONTEXT: usize = 20;

impl Find {
    pub fn load() -> Find {
        let mut config = Find::default();
        if let Some(path) = super::find_settings_path()
            && let Ok(text) = std::fs::read_to_string(path)
            && let Ok(user) = super::jsonc::from_str(&text)
        {
            config = user;
        }
        config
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

    pub fn context(&self) -> usize {
        self.context_lines.min(MAX_CONTEXT)
    }
}

/// `*` stands for anything, including nothing; everything else is itself.
///
/// Walked rather than compiled: a handful of patterns are asked about every
/// entry of a walk, and a regex per entry — or a regex cache keyed by a string
/// — costs more than this does.
pub(super) fn matches(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(first) = parts.next() else {
        return true;
    };
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let mut last: Option<&str> = None;
    for part in parts {
        // The tail of the pattern has to be the tail of the name, or `dist*`
        // would match `distant` at the wrong end of it.
        last = Some(part);
        if part.is_empty() {
            continue;
        }
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    match last {
        // No `*` at all: the whole name had to be the pattern.
        None => rest.is_empty(),
        // A `*` at the end takes whatever is left.
        Some(part) => part.is_empty() || rest.is_empty(),
    }
}

impl Find {
    /// The file as the user keeps it: only what differs from the defaults,
    /// each under the line that says what it does.
    pub fn to_jsonc(&self) -> Result<String, String> {
        super::overrides(FIND, self, &Find::default(), DOCS)
    }

    /// Write it back, from a worker. See `lsp::Lsp::save`.
    pub fn save(&self) -> Result<String, String> {
        super::write_user(super::find_settings_path(), &self.to_jsonc()?)
    }
}

/// Every entry, and the line above it. Read by the settings window as well as
/// by the test below.
pub const DOCS: &[(&str, &str)] = &[
    (
        "ignore",
        "Names that Find in Files and Find Files Named walk past, folders and files alike — for example [\"node_modules\", \"dist\", \".git\"]. A name, not a path, so it applies wherever it turns up; `*` stands for anything. Empty means nothing is skipped.",
    ),
    (
        "context_lines",
        "Lines shown above and below each match in a Find in Files tab. They can be edited and saved back like the matches.",
    ),
];

/// Where the settings window puts a heading in this file.
pub const SECTIONS: &[(&str, &str)] = &[
    ("ignore", "What a Walk Goes Past"),
    ("context_lines", "What a Result Shows"),
];

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Nothing is skipped until somebody says so.
    #[test]
    fn an_empty_list_skips_nothing() {
        let find = Find::default();
        assert!(!find.skips("node_modules"));
        assert!(!find.skips(".git"));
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
