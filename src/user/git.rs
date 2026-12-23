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
            branch_delete: argv(&["branch", "-d"]),
            init: argv(&["init"]),
            clone: argv(&["clone", "--recursive"]),
            push: argv(&["push"]),
            pull: argv(&["pull"]),
            remove: argv(&["rm", "-r", "--cached"]),
        }
    }
}

impl Git {
    /// The defaults, then the user's file on top of them. A file that will not
    /// parse loses only itself.
    pub fn load(last: &Git) -> (Git, Vec<String>) {
        let (read, errors) = super::read_answers::<Git>(GIT, super::git_settings_path(), last);
        (read.filled(), errors)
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


    /// Write it back, from a worker. See `lsp::Lsp::save`.
    pub fn save(&self) -> Result<String, String> {
        super::save_answers(GIT, super::git_settings_path(), self, &Git::default(), DOCS, |text| {
            super::answers_in::<Git>(GIT, text, &Git::default()).0.filled()
        })
    }
}

/// Every entry, in the order the file lists them, and the one line each gets
/// above it. Checked against the struct by a test, so an entry nobody
/// described does not get past `cargo test` — and read by the settings
/// window, which builds its rows out of this and nothing else.
pub const DOCS: &[(&str, &str)] = &[
    ("status", "Arguments for Status. The selected paths are added after `--`; nothing is added when the whole repository is selected."),
    ("diff", "Arguments for Diff, the working tree against HEAD. `-w` ignores whitespace and `-U15` sets the lines of context."),
    ("diff_whitespace", "Arguments for Diff (whitespace), which shows whitespace changes too."),
    ("compare", "Arguments for Compare. `--no-index` compares any two files or folders, in a repository or not."),
    ("log_patch", "Arguments for Diff (previous), the latest commits as patches. `-n` sets how many."),
    ("log", "Arguments for Log, a graph with one line per commit. `--pretty` sets the format of the line."),
    ("log_long", "Arguments for Log (long), which also lists the files each commit changed."),
    ("add", "Arguments for Add. The selected paths are added at the end."),
    ("add_all", "Arguments for Add when the whole repository is selected."),
    ("commit", "Arguments for Commit. `-m`, your message and the selected paths are added at the end. Options such as --signoff or --no-verify go here."),
    ("commit_amend", "Arguments for Commit Amend, which redoes the last commit and keeps its message."),
    ("commit_undo", "Arguments for Commit Undo, which removes the last commit and keeps its changes staged."),
    ("revert", "Arguments for the first step of Revert, which restores tracked files."),
    ("revert_clean", "Arguments for the second step of Revert, which deletes untracked files."),
    ("branch_delete", "Arguments for Branch: Delete…. The branch is added at the end. `-d` refuses to delete an unmerged branch; `-D` deletes it anyway."),
    ("init", "Arguments for Init, run in the selected folder."),
    ("clone", "Arguments for Clone…. The URL is added at the end."),
    ("push", "Arguments for Push, which sends the current branch to its remote. `--all` pushes every branch."),
    ("pull", "Arguments for Pull."),
    ("remove", "Arguments for Remove. `--cached` takes the file out of the repository and keeps it on disk."),
];

/// Where the settings window puts a heading in this file. See
/// `lsp::SECTIONS`.
pub const SECTIONS: &[(&str, &str)] = &[
    ("status", "Status and History"),
    ("add", "Commit"),
    ("revert", "Revert"),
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
            &crate::user::documented(&Git::default(), DOCS).unwrap(),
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
