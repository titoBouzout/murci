//! `settings/git.json`: the argv the Git menu runs.
//!
//! Every entry here is *the arguments after `git`*, for one operation, as a
//! list of words. The editor adds two things to it and nothing else: the
//! pathspec of what was picked (`-- src/main.rs`, and nothing at all when the
//! whole repository was), and the one value the user was asked for (a commit
//! message, a URL, a branch), appended at the end. So the file is not a set of
//! knobs standing in front of git — it *is* the command line, and anything git
//! accepts there is available without the editor knowing the flag exists.
//!
//! Which is also what makes it the answer to "how much of the output do I
//! want": `-U15`, `--stat`, `--graph`, `-n 1000` and the `--pretty` format are
//! in these lists, so how a log or a diff reads is the user's to say. The one
//! word worth leaving alone is `--no-color`: the output lands in a buffer that
//! the editor colours with its own Diff syntax, and git's escape codes would
//! arrive as literal characters in the text.
//!
//! **Not every operation is here, on purpose.** An entry earns its place by
//! having something in its argv that a person could reasonably want different
//! — how many commits a log shows, whether a delete is `-d` or `-D`, whether a
//! clone takes submodules. `git switch <branch>`, `git mv <from> <to>` and
//! `git remote add origin <url>` are the command and its object with nothing
//! to tune between them; a line in this file for each of them would be a
//! longer file that answers no question. They stay in `git::Op::plan`, which
//! is where the argv that is not configurable lives.
//!
//! The editor never writes this file — nothing in it is changed by a chord or
//! a menu — so what is on disk is only ever what the user typed there.

use serde::{Deserialize, Serialize};

pub const GIT: &str = "settings/git.json";
pub const DEFAULT_GIT: &str = include_str!("../../assets/settings/git.json");

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Git {
    /// `Status`. The pathspec of what was picked follows.
    pub status: Vec<String>,
    /// `Diff`: the working tree against `HEAD`, with re-indentation ignored —
    /// `-w`, which is why this is the entry the menu reaches for first. A diff
    /// full of whitespace is a diff nobody reads.
    pub diff: Vec<String>,
    /// `Diff (whitespace)`: the same, whitespace and all, for when whitespace
    /// is the thing being looked at.
    pub diff_whitespace: Vec<String>,
    /// `Compare`, which is the one that is not about a repository:
    /// `--no-index` diffs any two paths on disk. No `-w` — one file against
    /// another, and whitespace is one of the ways two files differ.
    pub compare: Vec<String>,
    /// `Diff (previous)`: the last few commits as patches, so it is what
    /// changed here recently rather than who changed it.
    pub log_patch: Vec<String>,
    /// `Log`: the graph, one line a commit.
    pub log: Vec<String>,
    /// `Log (long)`: the same with the file lists.
    pub log_long: Vec<String>,
    /// `Add`, with the picked paths after it.
    pub add: Vec<String>,
    /// `Add` when the whole repository was picked — a bare `git add` adds
    /// nothing at all, so the tree has to be spelled out.
    pub add_all: Vec<String>,
    /// `Commit`. `-m <message>` and then the picked paths are appended, so
    /// what belongs here is what goes in front of them: `--signoff`,
    /// `--no-verify`, an author.
    pub commit: Vec<String>,
    /// `Commit Amend`: the last commit again, message and all.
    pub commit_amend: Vec<String>,
    /// `Commit Undo`: the commit goes, the changes stay staged.
    pub commit_undo: Vec<String>,
    /// `Revert`, first half: put back what is tracked.
    pub revert: Vec<String>,
    /// `Revert`, second half: delete what is not tracked. Together the two are
    /// "make this look like `HEAD`" — this is the half that deletes files, and
    /// the one to edit if that is not what you want it to mean.
    pub revert_clean: Vec<String>,
    /// `Branch: Delete…`, with the branch appended. `-D` deletes a branch that
    /// was never merged; `-d` refuses to.
    pub branch_delete: Vec<String>,
    /// `Init`, in the folder that was picked.
    pub init: Vec<String>,
    /// `Clone…`, with the URL appended.
    pub clone: Vec<String>,
    /// `Push`.
    pub push: Vec<String>,
    /// `Pull`.
    pub pull: Vec<String>,
    /// `Remove`: out of the repository, still on disk — which is what
    /// `--cached` means, and taking it out is what makes this delete files.
    pub remove: Vec<String>,
}

/// Written out rather than parsed from the template, so the defaults are in
/// Rust and the file is what they produce — the same way round as every other
/// settings file here.
impl Default for Git {
    fn default() -> Git {
        let argv = |args: &[&str]| args.iter().map(|a| (*a).to_string()).collect();
        Git {
            status: argv(&["status"]),
            diff: argv(&["diff", "HEAD", "--no-color", "-U15", "-w"]),
            diff_whitespace: argv(&["diff", "HEAD", "--no-color", "-U15"]),
            compare: argv(&["diff", "--no-index", "--no-color", "-U15"]),
            log_patch: argv(&["log", "-n", "10", "-p", "--decorate", "--no-color", "-w"]),
            log: argv(&[
                "log",
                "-n",
                "1000",
                "--pretty=format:%h %<(12,trunc)%an %ad %s",
                "--date=short",
                "--graph",
                "--no-color",
            ]),
            log_long: argv(&["log", "-n", "1000", "--stat", "--graph", "--no-color"]),
            add: argv(&["add"]),
            add_all: argv(&["add", "--all"]),
            commit: argv(&["commit"]),
            commit_amend: argv(&["commit", "--amend", "-C", "HEAD"]),
            commit_undo: argv(&["reset", "--soft", "HEAD^"]),
            revert: argv(&["checkout", "HEAD"]),
            revert_clean: argv(&["clean", "-f", "-d"]),
            branch_delete: argv(&["branch", "-D"]),
            init: argv(&["init"]),
            clone: argv(&["clone", "--recursive"]),
            push: argv(&["push", "--all"]),
            pull: argv(&["pull"]),
            remove: argv(&["rm", "-r", "--cached"]),
        }
    }
}

impl Git {
    /// The template, then the user's file on top of it. A file that will not
    /// parse loses only itself.
    pub fn load() -> Git {
        let mut config: Git = super::jsonc::from_str(DEFAULT_GIT).unwrap_or_default();
        if let Some(path) = super::git_settings_path()
            && let Ok(text) = std::fs::read_to_string(path)
                && let Ok(user) = super::jsonc::from_str(&text) {
                    config = user;
                }
        config.filled()
    }

    /// An entry emptied goes back to the default.
    ///
    /// An empty list is the one value that cannot mean anything: it would run
    /// `git` with no arguments at all, in the user's repository, and print the
    /// usage page into a tab called "Status". Somebody who wants an operation
    /// gone takes its line out of `menus/git.json`, which is the file about
    /// what the menu offers; this one is about what the words are.
    pub fn filled(mut self) -> Git {
        let default = Git::default();
        for (mine, theirs) in self.each_mut().into_iter().zip(default.each()) {
            if mine.is_empty() {
                *mine = theirs.clone();
            }
        }
        self
    }

    /// Every entry, in the order the file lists them. Two functions rather
    /// than one because the same list is wanted by value and by reference, and
    /// bounded by the struct either way — twenty entries, never a search.
    fn each(&self) -> Vec<&Vec<String>> {
        vec![
            &self.status,
            &self.diff,
            &self.diff_whitespace,
            &self.compare,
            &self.log_patch,
            &self.log,
            &self.log_long,
            &self.add,
            &self.add_all,
            &self.commit,
            &self.commit_amend,
            &self.commit_undo,
            &self.revert,
            &self.revert_clean,
            &self.branch_delete,
            &self.init,
            &self.clone,
            &self.push,
            &self.pull,
            &self.remove,
        ]
    }

    fn each_mut(&mut self) -> Vec<&mut Vec<String>> {
        vec![
            &mut self.status,
            &mut self.diff,
            &mut self.diff_whitespace,
            &mut self.compare,
            &mut self.log_patch,
            &mut self.log,
            &mut self.log_long,
            &mut self.add,
            &mut self.add_all,
            &mut self.commit,
            &mut self.commit_amend,
            &mut self.commit_undo,
            &mut self.revert,
            &mut self.revert_clean,
            &mut self.branch_delete,
            &mut self.init,
            &mut self.clone,
            &mut self.push,
            &mut self.pull,
            &mut self.remove,
        ]
    }

    /// The file as the user reads it — the same text the template ships,
    /// written from the same table, so a list edited in the settings window
    /// comes back with the line above it saying what it runs.
    pub fn to_jsonc(&self) -> Result<String, String> {
        super::documented(self, DOCS)
    }

    /// Write it back, from a worker. See `lsp::Lsp::save`.
    pub fn save(&self) -> Result<String, String> {
        super::write_user(super::git_settings_path(), &self.to_jsonc()?)
    }
}

/// Every entry, in the order the file lists them, and the one line each gets
/// above it. Checked against the struct by a test, so an entry nobody
/// described does not get past `cargo test` — and read by the settings
/// window, which builds its rows out of this and nothing else.
pub const DOCS: &[(&str, &str)] = &[
    ("status", "Status. The paths that were picked are appended to every list here, as `-- <paths>`; nothing is appended when the whole repository was picked."),
    ("diff", "Diff: the working tree against HEAD. `-w` ignores re-indentation, and `-U15` is how many lines of context each hunk carries."),
    ("diff_whitespace", "Diff (whitespace): the same diff with whitespace changes shown, for when whitespace is what you are looking at."),
    ("compare", "Compare, the one that needs no repository: `--no-index` diffs any two paths on disk — two files, or two folders."),
    ("log_patch", "Diff (previous): the last few commits as patches. `-n` is how many."),
    ("log", "Log: the graph, one line a commit. The `--pretty` format is the line."),
    ("log_long", "Log (long): the same, with the files each commit touched."),
    ("add", "Add, with the picked paths after it."),
    ("add_all", "Add when the whole repository was picked — a bare `git add` adds nothing, so the tree is spelled out."),
    ("commit", "Commit. `-m <your message>` and then the picked paths are appended, so this is what goes in front of them: --signoff, --no-verify, an author."),
    ("commit_amend", "Commit Amend: the last commit again, keeping its message."),
    ("commit_undo", "Commit Undo: the commit goes, the changes stay staged."),
    ("revert", "Revert, first half: put back what is tracked."),
    ("revert_clean", "Revert, second half: delete what is not tracked. This is the half that deletes files."),
    ("branch_delete", "Branch: Delete…, with the branch appended. `-D` deletes a branch that was never merged; `-d` refuses to."),
    ("init", "Init, in the folder that was picked."),
    ("clone", "Clone…, with the URL appended."),
    ("push", "Push."),
    ("pull", "Pull."),
    ("remove", "Remove: out of the repository, still on disk — which is what --cached means."),
];

/// Where the settings window puts a heading in this file. See
/// `lsp::SECTIONS`.
pub const SECTIONS: &[(&str, &str)] = &[
    ("status", "Looking"),
    ("add", "Committing"),
    ("revert", "Putting Back"),
    ("branch_delete", "Branches"),
    ("init", "Repositories"),
    ("push", "Remotes"),
    ("remove", "Files"),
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
        super::super::assert_documented(&Git::default(), DOCS);
    }

    /// The template *is* the defaults, written by the same function that would
    /// write the user's file.
    #[test]
    fn the_template_is_what_we_would_write() {
        super::super::expect_asset(
            "assets/settings/git.json",
            DEFAULT_GIT,
            &Git::default().to_jsonc().unwrap(),
        );
    }

    /// A list the user emptied is not an argument-less `git`.
    #[test]
    fn an_emptied_entry_falls_back() {
        let config: Git = serde_json::from_str(r#"{ "status": [], "log": ["log", "-n", "5"] }"#)
            .unwrap();
        let config = config.filled();
        assert_eq!(config.status, Git::default().status);
        assert_eq!(config.log, vec!["log", "-n", "5"]);
    }

    /// `each` and `each_mut` are written out by hand, so they are one edit
    /// apart from disagreeing with each other and with the struct.
    #[test]
    fn every_entry_is_in_both_lists() {
        let mut config = Git::default();
        let described = DOCS.len();
        assert_eq!(config.each().len(), described);
        assert_eq!(config.each_mut().len(), described);
    }
}
