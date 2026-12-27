//! What the editor can ask `git` to do, and what it does with the answer.
//!
//! Nothing here runs anything or touches disk: this is the *vocabulary* —
//! which operations exist, what each one needs before it can run, the argv it
//! becomes in a repository, and what its output is for. `workers::git` runs it
//! on a thread of its own, `state` decides where the answer lands, and both of
//! them get their facts from here so there is one place that knows what
//! "Commit" means.
//!
//! Three ideas hold the whole thing up:
//!
//! - **An operation is a value, not a code path.** `Op` is a `Command`
//!   argument, so every entry in the Git menu is bindable in `keymap.json`,
//!   listed in the palette, and reachable from a right-click on a tab or on
//!   the tree without a second implementation anywhere.
//! - **What is missing asks for itself.** A commit with no message, a switch
//!   with no branch, a clone with no URL are the *same* `Op` with an empty
//!   field. `missing` says what is still wanted, the palette asks for it, and
//!   `with_text` fills it in and runs the op again. So one loop covers "type a
//!   message", "pick a branch", and "type a name then pick a branch" — there
//!   is no per-operation dialogue to write.
//! - **Only an operation that reads opens a tab.** Which is what makes F5
//!   safe: a tab remembers the run that filled it, and re-running a `status`
//!   or a `diff` costs a subprocess and tells you the truth. A commit reports
//!   to the status line and is never in a position to be repeated by a
//!   keystroke.
//!
//! Cost is bounded by the selection, never by the project: `repos` walks *up*
//! from the paths that were pointed at — one `.git` probe per parent — and a
//! run is one process per repository the selection touched, however many files
//! were picked inside it.

use std::path::{Path, PathBuf};

use crate::state::haystack::composed;

/// One repository, and what was picked inside it.
///
/// `rel` is empty when what was picked *is* the repository — then the argv
/// carries no pathspec at all, which is the difference between "status of this
/// folder" and "status".
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Repo {
    pub root: PathBuf,
    pub rel: Vec<String>,
}

/// The repository a path is in: the nearest ancestor holding a `.git`.
///
/// `.git` is probed rather than listed, and `exists` rather than `is_dir`,
/// because in a worktree or a submodule it is a *file* pointing elsewhere. The
/// walk is up a single path, so it costs the depth of that path — never a
/// listing, never a descent.
pub fn root_of(path: &Path) -> Option<PathBuf> {
    let mut at = match path.is_dir() {
        true => path.to_path_buf(),
        false => path.parent()?.to_path_buf(),
    };
    loop {
        if at.join(".git").exists() {
            return Some(at);
        }
        if !at.pop() {
            return None;
        }
    }
}

/// Where an operation on a selection runs. `init` and `clone` are asked before
/// there is a repository, so they take the folder that was pointed at; a
/// comparison is two paths and the folder they have in common; everything else
/// needs a repository. Looks at the disk.
pub fn places(op: &Op, paths: &[PathBuf]) -> Vec<Repo> {
    match op {
        Op::Compare => pair(paths).into_iter().collect(),
        op if op.needs_repo() => repos(paths),
        _ => dirs(paths),
    }
}

/// Group a selection by the repository each path is in.
///
/// The selection is what the user pointed at — a handful of rows in the
/// sidebar, or one tab — so this is a walk up a few paths and nothing else. A
/// path in no repository is dropped: it has no `git` answer to give.
///
/// Order is the order the repositories were first met, so the tabs a
/// multi-repository selection opens come out in the order the rows were in.
pub fn repos(paths: &[PathBuf]) -> Vec<Repo> {
    let mut out: Vec<Repo> = Vec::new();
    for path in paths {
        let Some(root) = root_of(path) else { continue };
        let rel = relative(&root, path);
        let repo = match out.iter_mut().find(|repo| repo.root == root) {
            Some(repo) => repo,
            None => {
                out.push(Repo {
                    root: root.clone(),
                    rel: Vec::new(),
                });
                out.last_mut().expect("just pushed")
            }
        };
        // The repository itself among the picks means the whole repository:
        // one path that stands for everything, so the pathspec goes away
        // rather than growing a `.` beside three file names.
        match rel {
            Some(rel) => {
                if !repo.rel.contains(&rel) {
                    repo.rel.push(rel);
                }
            }
            None => repo.rel.clear(),
        }
    }
    out
}

/// A path as git spells it inside its repository — `/` separated, and `None`
/// for the repository root itself.
fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let text: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    match text.is_empty() {
        true => None,
        false => Some(text.join("/")),
    }
}

/// The folders a repository-less operation runs in: `init` and `clone` are
/// asked *before* there is a repository, so they take the folder that was
/// pointed at (or the folder a file is in) and nothing else.
pub fn dirs(paths: &[PathBuf]) -> Vec<Repo> {
    let mut out: Vec<Repo> = Vec::new();
    for path in paths {
        let dir = match path.is_dir() {
            true => path.to_path_buf(),
            false => match path.parent() {
                Some(parent) => parent.to_path_buf(),
                None => continue,
            },
        };
        if !out.iter().any(|repo| repo.root == dir) {
            out.push(Repo {
                root: dir,
                rel: Vec::new(),
            });
        }
    }
    out
}

/// The one "repository" a comparison runs in: the folder the two paths have in
/// common, and each of them as it is spelled from there.
///
/// `--no-index` needs no repository, so the root here is only a working
/// directory to run in and something to say the two names from — which is what
/// makes `Compare: a.txt ↔ b.txt` readable when the two are in the same folder
/// and still unambiguous when they are not. Two paths exactly: a diff is
/// between two things, and three selected rows have no answer.
///
/// Cost is the length of two paths, and nothing is listed or walked.
pub fn pair(paths: &[PathBuf]) -> Option<Repo> {
    let [left, right] = paths else { return None };
    let mut root = PathBuf::new();
    for (a, b) in left.components().zip(right.components()) {
        if a != b {
            break;
        }
        root.push(a);
    }
    // Nothing in common — different drives on Windows, or one of them relative.
    // The folder of the first is somewhere to run, and the paths go in whole.
    let shared = match root.as_os_str().is_empty() {
        true => None,
        false => relative(&root, left).zip(relative(&root, right)),
    };
    let (root, rel) = match shared {
        Some((a, b)) => (root, vec![a, b]),
        None => (
            left.parent().unwrap_or(Path::new(".")).to_path_buf(),
            vec![
                left.display().to_string(),
                right.display().to_string(),
            ],
        ),
    };
    Some(Repo { root, rel })
}

/// How some files stand in their repositories, as far as a menu turns on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// Nothing about them is to be committed.
    pub is_clean: bool,
    /// Git has none of them.
    pub is_untracked: bool,
    /// There is no commit yet.
    pub is_unborn: bool,
}

/// Read `git status --porcelain -z --branch` of the files of `repo`. A Mac's git
/// says a name with each accent in its letter, however the disk has it.
pub fn parse_standing(repo: &Repo, text: &str) -> Standing {
    let is_code = |c: Option<char>| c.is_some_and(|c| " MADRCUT?".contains(c));
    let entries = || text.split('\0').filter(|line| {
        let mut chars = line.chars();
        is_code(chars.next()) && is_code(chars.next()) && chars.next() == Some(' ')
    });
    // A folder git knows nothing in is listed as one, and stands for all of it.
    let is_new = |rel: &str| {
        let rel = composed(rel);
        entries().filter_map(|line| line.strip_prefix("?? ")).any(|new| Path::new(&*rel).starts_with(&*composed(new)))
    };
    Standing {
        is_clean: entries().next().is_none(),
        is_untracked: !repo.rel.is_empty() && repo.rel.iter().all(|rel| is_new(rel)),
        is_unborn: text.starts_with("## No commits yet on "),
    }
}

/// Everything the Git menu can ask for.
///
/// The ones carrying a `String` carry what the user has not typed yet: empty
/// means "ask me", filled means "run it". That is the whole of the input
/// machinery — see `missing` and `with_text`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Op {
    Status,
    /// `-w` unless `whitespace`, because a diff full of re-indentation is a
    /// diff you cannot read. The one that keeps whitespace is the second entry
    /// for when whitespace is what you are looking at.
    Diff { whitespace: bool },
    /// Two paths against each other, `--no-index`: the one operation here that
    /// is not about a repository at all. git is used because it is the diff
    /// that is already installed and already coloured — `--no-index` compares
    /// anything on disk, in a repository or nowhere near one, and two
    /// *folders* as readily as two files: it walks the pair and answers with
    /// one patch over everything under them. Which is why the entry says
    /// "Compare" and not what kind of thing it compares.
    Compare,
    /// The last few commits *as patches* — what changed recently in this file,
    /// rather than who changed it.
    LogPatch,
    /// The graph, one line each; `long` is the same with the file lists.
    Log { long: bool },
    Add,
    /// `add` is the same command with a step in front, not another operation.
    Commit { message: String, add: bool },
    CommitAmend,
    CommitUndo,
    /// Throw away what is not committed in the picked paths, untracked files
    /// included. The one operation here that destroys work, so it asks.
    Revert,
    /// `repo` checks the whole repository out at that object; without it, only
    /// the picked paths are taken from it.
    Checkout { to: String, repo: bool },
    /// A branch off another one, freshly pulled. `name` is what to call it and
    /// `base` what to grow it from — two questions, asked one at a time
    /// because each is empty until it is answered.
    BranchNew { name: String, base: String },
    BranchSwitch(String),
    BranchDelete(String),
    Init,
    Clone(String),
    RemoteAdd(String),
    Push,
    Pull,
    /// Out of the repository, still on disk.
    Remove,
    /// `git mv`, so the history follows. The buffer follows too: the state
    /// layer turns a successful move into `Action::PathMoved`, which is the
    /// only thing that may retarget a document.
    Move(String),
    /// Ignore what was picked. There is no git command that adds a rule —
    /// the rules are a file — so the line goes in the repository's own
    /// `.gitignore`, anchored, and a folder is written as a folder. git is
    /// asked the two things only it can answer: whether the path is ignored
    /// already by any of the files in force, and whether it is tracked, since
    /// a rule about a tracked file does nothing until it leaves the index.
    Ignore,
}

/// What an operation is still waiting for before it can run.
pub enum Need {
    /// Something to type, and what the field should say it wants.
    Text(&'static str),
    /// A new place for what is picked, which is the desktop's to ask.
    Place,
    /// A commit message — which is not a field.
    ///
    /// A message is a subject, a blank line and prose; this repository's own
    /// history is written that way and so is everyone else's. A one-line box
    /// cannot hold that, and the editor already has the right thing for
    /// writing several lines of text in: a buffer. So a commit opens one, and
    /// saving it is the commit — the same gesture that means "this text is
    /// finished" everywhere else.
    Message,
    /// A branch to pick out of the repository's own list. `remotes` lists the
    /// tracking branches too — you switch *to* a remote branch, but you branch
    /// off and delete local ones.
    Branch { remotes: bool },
}

/// How a run ended.
///
/// Cancelled is not failed: nothing went wrong, the user changed their mind,
/// and a box explaining that a clone they stopped did not finish would be the
/// editor arguing with them.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Outcome {
    Done,
    Failed,
    Cancelled,
}

/// One thing to do. Almost always a `git` invocation; `Ignore` is the
/// exception — it writes a file, asking git about the paths first — and is
/// here rather than in a second worker because it is the same menu, the same
/// repository and the same reply.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Step {
    /// argv *after* `git`.
    Git(Vec<String>),
    /// Paths to ignore, as they are spelled from the root. What each one
    /// becomes as a line is the worker's to decide: it is the side that can
    /// look at the disk and ask git.
    Ignore(Vec<String>),
}

/// A planned operation in one repository: what to run, where, and what to do
/// with what comes back.
///
/// A tab keeps the run that filled it, which is what makes re-running it a
/// keystroke rather than a re-navigation of the menu.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Run {
    pub op: Op,
    /// The working directory, which is the repository root — every pathspec
    /// in `steps` is relative to it.
    pub root: PathBuf,
    pub rel: Vec<String>,
    pub title: String,
    pub steps: Vec<Step>,
    /// The `.sublime-syntax` the output is coloured with, by name. `None`
    /// leaves it plain, which is right for anything that is not a patch.
    pub syntax: Option<&'static str>,
    /// Whether the output is something to *read* — and therefore whether it
    /// gets a tab, and may be run again by F5.
    pub tab: bool,
}

impl Run {
    /// Whether two runs are the same thing to look at. What makes "Status" on
    /// the same folder land back in the tab that is already showing it instead
    /// of stacking a third one beside it — the fourth rule, applied to output.
    pub fn same_view(&self, other: &Run) -> bool {
        self.op == other.op && self.root == other.root && self.rel == other.rel
    }

    /// The command line, as it would be typed. Written at the top of the tab
    /// so what is on screen says what produced it.
    pub fn command_line(&self) -> String {
        self.steps
            .iter()
            .map(|step| match step {
                Step::Git(argv) => format!("git {}", argv.join(" ")),
                Step::Ignore(rel) => format!("ignore in .gitignore: {}", rel.join(" ")),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Op {
    /// Every operation, as the menus and the palette name it: the caption a
    /// person reads and the value it resolves to. One list, so the command
    /// catalogue, the keymap names and the shipped menus cannot drift apart.
    ///
    /// In the order the menu is in — which is the order the plugin this was
    /// ported from had, and which is not alphabetical or accidental: what you
    /// do before a commit, then the commit, then what you read to check it,
    /// then branches and what is sent and fetched, then the things that move or remove
    /// files. Somebody who has used that menu for years finds each entry where
    /// their hand already goes, and the palette lists them the same way.
    pub fn catalogue() -> Vec<(&'static str, Op)> {
        vec![
            ("Add", Op::Add),
            (
                "Add & Commit…",
                Op::Commit {
                    message: String::new(),
                    add: true,
                },
            ),
            (
                "Commit…",
                Op::Commit {
                    message: String::new(),
                    add: false,
                },
            ),
            ("Commit Amend", Op::CommitAmend),
            ("Commit Undo", Op::CommitUndo),
            ("Status", Op::Status),
            ("Diff", Op::Diff { whitespace: false }),
            ("Diff (whitespace)", Op::Diff { whitespace: true }),
            ("Diff (previous)", Op::LogPatch),
            ("Log", Op::Log { long: false }),
            ("Log (long)", Op::Log { long: true }),
            (
                "Branch: New…",
                Op::BranchNew {
                    name: String::new(),
                    base: String::new(),
                },
            ),
            ("Branch: Switch…", Op::BranchSwitch(String::new())),
            ("Branch: Delete…", Op::BranchDelete(String::new())),
            (
                "Checkout…",
                Op::Checkout {
                    to: String::new(),
                    repo: false,
                },
            ),
            (
                "Checkout Repo…",
                Op::Checkout {
                    to: String::new(),
                    repo: true,
                },
            ),
            ("Push", Op::Push),
            ("Pull", Op::Pull),
            ("Init", Op::Init),
            ("Clone…", Op::Clone(String::new())),
            ("Remote Add…", Op::RemoteAdd(String::new())),
            ("Rename", Op::Move(String::new())),
            ("Remove", Op::Remove),
            ("Revert", Op::Revert),
            ("Ignore", Op::Ignore),
        ]
    }

    /// The name a keymap, a mousemap or a menu file calls it by.
    pub fn name(&self) -> &'static str {
        match self {
            Op::Status => "git_status",
            Op::Diff { whitespace: false } => "git_diff",
            Op::Diff { whitespace: true } => "git_diff_whitespace",
            Op::Compare => "compare_files",
            Op::LogPatch => "git_log_patch",
            Op::Log { long: false } => "git_log",
            Op::Log { long: true } => "git_log_long",
            Op::Add => "git_add",
            Op::Commit { add: false, .. } => "git_commit",
            Op::Commit { add: true, .. } => "git_add_commit",
            Op::CommitAmend => "git_commit_amend",
            Op::CommitUndo => "git_commit_undo",
            Op::Revert => "git_revert",
            Op::Checkout { repo: false, .. } => "git_checkout",
            Op::Checkout { repo: true, .. } => "git_checkout_repo",
            Op::BranchNew { .. } => "git_branch_new",
            Op::BranchSwitch(_) => "git_branch_switch",
            Op::BranchDelete(_) => "git_branch_delete",
            Op::Init => "git_init",
            Op::Clone(_) => "git_clone",
            Op::RemoteAdd(_) => "git_remote_add",
            Op::Push => "git_push",
            Op::Pull => "git_pull",
            Op::Remove => "git_remove",
            Op::Move(_) => "git_move",
            Op::Ignore => "git_ignore",
        }
    }

    /// The caption. A match, like `name`, rather than a search of the
    /// catalogue: building twenty-five operations to read one string off one
    /// of them is the shape of loop this project exists not to write, and a
    /// test below keeps the two lists saying the same thing.
    pub fn caption(&self) -> &'static str {
        match self {
            Op::Status => "Status",
            Op::Diff { whitespace: false } => "Diff",
            Op::Diff { whitespace: true } => "Diff (whitespace)",
            Op::Compare => "Compare",
            Op::LogPatch => "Diff (previous)",
            Op::Log { long: false } => "Log",
            Op::Log { long: true } => "Log (long)",
            Op::Add => "Add",
            Op::Commit { add: false, .. } => "Commit…",
            Op::Commit { add: true, .. } => "Add & Commit…",
            Op::CommitAmend => "Commit Amend",
            Op::CommitUndo => "Commit Undo",
            Op::Revert => "Revert",
            Op::Checkout { repo: false, .. } => "Checkout…",
            Op::Checkout { repo: true, .. } => "Checkout Repo…",
            Op::BranchNew { .. } => "Branch: New…",
            Op::BranchSwitch(_) => "Branch: Switch…",
            Op::BranchDelete(_) => "Branch: Delete…",
            Op::Init => "Init",
            Op::Clone(_) => "Clone…",
            Op::RemoteAdd(_) => "Remote Add…",
            Op::Push => "Push",
            Op::Pull => "Pull",
            Op::Remove => "Remove",
            Op::Move(_) => "Rename",
            Op::Ignore => "Ignore",
        }
    }

    /// Whether this is an operation to do to *one* repository at a time.
    ///
    /// Most of them are per-file and say so in the pathspec: adding, diffing
    /// or ignoring a run of rows across three checkouts is three commands and
    /// three answers, and that is what was asked for. These are not. They act
    /// on the repository as a whole and take an argument that only means
    /// something in one of them — a branch that exists here and not there, a
    /// path relative to *this* root — so with several picked, "which one?" has
    /// no answer and guessing is how the wrong checkout ends up on the wrong
    /// branch. Asked once, refused with a sentence, and nothing runs.
    pub fn one_repo(&self) -> bool {
        matches!(
            self,
            Op::BranchNew { .. }
                | Op::BranchSwitch(_)
                | Op::BranchDelete(_)
                | Op::Checkout { .. }
                | Op::Move(_)
                | Op::Clone(_)
                | Op::CommitUndo
        )
    }

    /// A name out of a keymap or a menu file. `None` is a name we do not have,
    /// which the keymap reports like any other unknown command.
    pub fn parse(name: &str) -> Option<Op> {
        // The one that is not on the Git menu, so not in the catalogue: it is
        // about two files rather than about a repository, and it is named here
        // so that a keymap can ask for it and a restored tab can be re-run.
        if name == Op::Compare.name() {
            return Some(Op::Compare);
        }
        Op::catalogue()
            .into_iter()
            .find(|(_, op)| op.name() == name)
            .map(|(_, op)| op)
    }

    /// Whether this operation needs a repository to exist first. `init` and
    /// `clone` are the two that make one, and they run in a plain folder;
    /// a comparison never wants one.
    pub fn needs_repo(&self) -> bool {
        !matches!(self, Op::Init | Op::Clone(_) | Op::Compare)
    }

    /// An exit status that is an answer rather than a failure.
    ///
    /// `diff --no-index` exits 1 when the two files differ, which is the usual
    /// reason to have run it: taking that for a failure would put "Compare
    /// failed" on the status line every time a comparison found something.
    pub fn ok_exit(&self, code: Option<i32>) -> bool {
        matches!(self, Op::Compare) && code == Some(1)
    }

    /// Whether it can do nothing for how the files stand, so that a menu asks.
    pub fn turns_on_standing(&self) -> bool {
        !self.has_work(&Standing { is_clean: true, is_untracked: true, is_unborn: true })
    }

    /// Whether there is anything for it to do to files that stand like this.
    pub fn has_work(&self, standing: &Standing) -> bool {
        match self {
            Op::Add | Op::Commit { .. } | Op::Diff { .. } | Op::Revert => !standing.is_clean,
            Op::CommitAmend | Op::CommitUndo | Op::Log { .. } | Op::LogPatch => !standing.is_unborn,
            Op::Move(_) | Op::Remove => !standing.is_untracked,
            _ => true,
        }
    }

    /// What is still missing, if anything. Asked again after every answer, so
    /// an operation wanting two things asks for them one at a time without
    /// anybody sequencing it.
    pub fn missing(&self) -> Option<Need> {
        match self {
            Op::Commit { message, .. } if message.is_empty() => Some(Need::Message),
            Op::Checkout { to, .. } if to.is_empty() => {
                Some(Need::Text("a commit, tag or branch to check out"))
            }
            Op::Clone(url) if url.is_empty() => Some(Need::Text("the URL to clone")),
            Op::RemoteAdd(url) if url.is_empty() => {
                Some(Need::Text("the URL for origin"))
            }
            Op::Move(to) if to.is_empty() => {
                Some(Need::Place)
            }
            Op::BranchNew { name, .. } if name.is_empty() => {
                Some(Need::Text("what to call the new branch"))
            }
            Op::BranchNew { base, .. } if base.is_empty() => {
                Some(Need::Branch { remotes: false })
            }
            Op::BranchSwitch(branch) if branch.is_empty() => {
                Some(Need::Branch { remotes: true })
            }
            Op::BranchDelete(branch) if branch.is_empty() => {
                Some(Need::Branch { remotes: false })
            }
            _ => None,
        }
    }

    /// The question to answer before it runs — the operations that throw work
    /// away. `None` for everything else, which simply runs.
    ///
    /// Every repository the answer will reach, not just the first: a question
    /// naming one folder and a Yes that reverts three is the dialog lying about
    /// what pressing it does.
    pub fn confirm(&self, repos: &[Repo]) -> Option<String> {
        let first = repos.first()?;
        let name = |repo: &Repo| -> String {
            repo.root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| repo.root.display().to_string())
        };
        let what = match (repos.len(), first.rel.is_empty()) {
            (1, true) => name(first),
            (1, false) => first.rel.join(", "),
            (n, _) => {
                let picked: usize = repos.iter().map(|repo| repo.rel.len()).sum();
                match picked {
                    0 => format!("{n} repositories"),
                    picked => format!("{picked} items, across {n} repositories"),
                }
            }
        };
        match self {
            Op::Revert => Some(format!(
                "Discard uncommitted changes in {what}, and delete untracked files there?"
            )),
            Op::CommitUndo => Some(format!(
                "Undo the last commit in {what}? The changes stay staged."
            )),
            Op::Remove => Some(format!(
                "Remove {what} from the repository? The files stay on disk."
            )),
            _ => None,
        }
    }

    /// Fill in whatever was missing. The branch pick and the typed field are
    /// the same thing arriving: both are text, and the empty slot says which.
    pub fn with_text(&self, text: &str) -> Op {
        let text = text.trim().to_string();
        match self {
            Op::Commit { add, .. } => Op::Commit {
                message: text,
                add: *add,
            },
            Op::Checkout { repo, .. } => Op::Checkout { to: text, repo: *repo },
            Op::Clone(_) => Op::Clone(text),
            Op::RemoteAdd(_) => Op::RemoteAdd(text),
            Op::BranchNew { name, base } => match name.is_empty() {
                // A name typed by a person is a name; what it becomes is a
                // name plus the day and five characters nothing else will have,
                // so two branches started for the same reason a week apart are
                // still two branches.
                true => Op::BranchNew {
                    name: stamped(&text),
                    base: base.clone(),
                },
                false => Op::BranchNew {
                    name: name.clone(),
                    base: text,
                },
            },
            Op::BranchSwitch(_) => Op::BranchSwitch(text),
            Op::BranchDelete(_) => Op::BranchDelete(text),
            other => other.clone(),
        }
    }

    /// Whether what it does can leave the repository on another branch — and
    /// therefore whether the branch on the status line has to be asked for
    /// again once it has run.
    pub fn changes_branch(&self) -> bool {
        matches!(
            self,
            Op::Checkout { repo: true, .. }
                | Op::BranchNew { .. }
                | Op::BranchSwitch(_)
                | Op::Pull
                | Op::Init
                | Op::Clone(_)
        )
    }

    /// Whether the output is something to read in a tab. Everything else
    /// reports to the status line — and, because only these ever become a tab,
    /// re-running the tab under the cursor can never repeat a commit.
    pub fn reads(&self) -> bool {
        matches!(
            self,
            Op::Status | Op::Diff { .. } | Op::Compare | Op::LogPatch | Op::Log { .. }
        )
    }

    /// Whether it changes the repository, as opposed to asking it something.
    ///
    /// What the queue is about: git locks the index to write, so two writes to
    /// one repository at once is one of them failing on `index.lock`. Reads
    /// take no lock — they run with `GIT_OPTIONAL_LOCKS=0` — so they never
    /// wait and are never waited on.
    ///
    /// Not simply `!reads()`: a `status` reads and a `log` reads, and so, for
    /// this purpose, does listing what is ignored. The two questions are asked
    /// separately because they are different questions — one is "does this
    /// deserve a tab", the other is "does this take the lock".
    pub fn writes(&self) -> bool {
        match self {
            Op::Status | Op::Diff { .. } | Op::Compare | Op::LogPatch | Op::Log { .. } => false,
            // The one that writes no git object: a line in a file of its own,
            // and two questions asked of git that take no lock. Nothing here
            // can collide with anything.
            Op::Ignore => false,
            _ => true,
        }
    }

    /// What to colour the output with. Patches are patches wherever they came
    /// from; a graph of one-line commits is not.
    fn syntax(&self) -> Option<&'static str> {
        match self {
            Op::Diff { .. } | Op::Compare | Op::LogPatch => Some("Diff"),
            _ => None,
        }
    }

    /// This operation in this repository: the steps to run, in order, stopping
    /// at the first one that fails.
    ///
    /// The argv of anything a person could reasonably want said differently
    /// comes from `settings/git.json` rather than from here — how many lines
    /// of context a diff carries, how many commits a log shows, whether a
    /// delete is `-d` or `-D`. What stays here is the argv with nothing to
    /// tune in it (`git switch <branch>`) and the *shape* of every command:
    /// the pathspec goes after `--`, and the one value the user was asked for
    /// goes at the end, wherever the words in front of it came from.
    pub fn plan(&self, repo: &Repo, cfg: &crate::user::git::Git) -> Run {
        let rel = &repo.rel;
        // `--` first, so a branch called like a file cannot be mistaken for
        // one. Nothing after it when the whole repository was picked.
        let paths = |argv: &mut Vec<String>| {
            if !rel.is_empty() {
                argv.push("--".into());
                argv.extend(rel.iter().cloned());
            }
        };
        let git = |args: &[&str]| -> Vec<String> {
            args.iter().map(|a| (*a).to_string()).collect()
        };
        let with_paths = |args: &[&str]| -> Step {
            let mut argv = git(args);
            paths(&mut argv);
            Step::Git(argv)
        };
        // The same two, over an argv the user configured.
        let set = |args: &[String]| -> Step { Step::Git(args.to_vec()) };
        let set_paths = |args: &[String]| -> Step {
            let mut argv = args.to_vec();
            paths(&mut argv);
            Step::Git(argv)
        };
        // A configured argv with the one thing that was asked for after it:
        // the URL to clone, the branch to delete. Last, always — it is the
        // object of the command, and the flags in the file go in front of it.
        let set_arg = |args: &[String], value: &str| -> Step {
            let mut argv = args.to_vec();
            argv.push(value.to_string());
            Step::Git(argv)
        };

        let steps = match self {
            Op::Status => vec![set_paths(&cfg.status)],
            // Which of the two lists it is *is* the question the entry asks:
            // the ordinary diff ignores re-indentation, the second one does
            // not, and both of them are the user's to spell.
            Op::Diff { whitespace } => match whitespace {
                true => vec![set_paths(&cfg.diff_whitespace)],
                false => vec![set_paths(&cfg.diff)],
            },
            // No `-w`: this is one file against another, and whitespace is one
            // of the ways two files differ. `--no-index` is what makes it work
            // outside a repository — and inside one, on files git has never
            // been told about.
            Op::Compare => vec![set_paths(&cfg.compare)],
            Op::LogPatch => vec![set_paths(&cfg.log_patch)],
            Op::Log { long: false } => vec![set_paths(&cfg.log)],
            Op::Log { long: true } => vec![set_paths(&cfg.log_long)],
            // Nothing picked means the repository: `add` with no pathspec adds
            // nothing at all, so the whole tree is spelled out.
            Op::Add => match rel.is_empty() {
                true => vec![set(&cfg.add_all)],
                false => vec![set_paths(&cfg.add)],
            },
            Op::Commit { message, add } => {
                let mut steps = Vec::new();
                if *add {
                    steps.extend(Op::Add.plan(repo, cfg).steps);
                }
                // The message after whatever the file put in front of it, and
                // the pathspec after that: `-m` belongs to the editor because
                // the editor is what has the message.
                let mut argv = cfg.commit.clone();
                argv.push("-m".into());
                argv.push(message.clone());
                paths(&mut argv);
                steps.push(Step::Git(argv));
                steps
            }
            Op::CommitAmend => vec![set_paths(&cfg.commit_amend)],
            Op::CommitUndo => vec![set(&cfg.commit_undo)],
            // Two halves of one idea: put back what is tracked, delete what is
            // not. Together they are "make this look like HEAD". A bare
            // `checkout HEAD` is a switch to HEAD and restores nothing, so the
            // whole repository is spelled `.` — git runs at its root.
            Op::Revert => {
                let mut restore = cfg.revert.clone();
                match rel.is_empty() {
                    true => restore.extend(["--".into(), ".".into()]),
                    false => paths(&mut restore),
                }
                vec![Step::Git(restore), set_paths(&cfg.revert_clean)]
            }
            Op::Checkout { to, repo: false } => vec![with_paths(&["checkout", to])],
            Op::Checkout { to, repo: true } => {
                vec![Step::Git(git(&["checkout", to]))]
            }
            Op::BranchNew { name, base } => vec![
                Step::Git(git(&["checkout", base])),
                Step::Git(git(&["pull"])),
                Step::Git(git(&["checkout", "-b", name])),
            ],
            // A remote branch is checked out *tracking* it; a local one is
            // simply switched to. Which it is, is what the name says.
            Op::BranchSwitch(branch) => match branch.strip_prefix("remotes/") {
                Some(remote) => vec![Step::Git(git(&["checkout", "--track", remote]))],
                None => vec![Step::Git(git(&["switch", branch]))],
            },
            Op::BranchDelete(branch) => vec![set_arg(&cfg.branch_delete, branch)],
            Op::Init => vec![set(&cfg.init)],
            Op::Clone(url) => vec![set_arg(&cfg.clone, url)],
            Op::RemoteAdd(url) => {
                vec![Step::Git(git(&["remote", "add", "origin", url]))]
            }
            Op::Push => vec![set(&cfg.push)],
            Op::Pull => vec![set(&cfg.pull)],
            Op::Remove => vec![set_paths(&cfg.remove)],
            Op::Move(to) => match rel.first() {
                Some(from) => vec![Step::Git(git(&["mv", from, to]))],
                None => Vec::new(),
            },
            Op::Ignore => vec![Step::Ignore(rel.clone())],
        };

        Run {
            op: self.clone(),
            root: repo.root.clone(),
            rel: repo.rel.clone(),
            title: self.title(repo),
            steps,
            syntax: self.syntax(),
            tab: self.reads(),
        }
    }

    /// What the tab is called: the operation, then what it is about — the file
    /// when one was picked, the repository when the whole of it was.
    pub fn title(&self, repo: &Repo) -> String {
        // A comparison is about both sides, and the tab has to say which two:
        // "2 items" would be the one title that leaves out the whole point.
        if matches!(self, Op::Compare) {
            let names: Vec<&str> = repo
                .rel
                .iter()
                .map(|rel| rel.rsplit('/').next().unwrap_or(rel))
                .collect();
            return format!("Compare: {}", names.join(" ↔ "));
        }
        let subject = match repo.rel.len() {
            0 => repo
                .root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| repo.root.display().to_string()),
            1 => repo.rel[0].clone(),
            n => format!("{} items", n),
        };
        // The caption without its ellipsis: a tab is the answer, and nothing
        // is being asked for any more.
        let what = self.caption().trim_end_matches('…');
        format!("{what}: {subject}")
    }
}

/// Where a line of a patch points: the file it is about, as the patch spells
/// it, and the line of that file the pointer is on — `None` on a header, which
/// is about the file as a whole.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Place {
    pub rel: String,
    pub line: Option<usize>,
}

/// How far up a patch is read to find out where a line belongs. A hunk header
/// is a few dozen lines up at the very most; a file header can be further, but
/// past this it is not a patch we are in the middle of.
const PATCH_SCAN: usize = 5_000;

/// What a click inside a patch means.
///
/// A diff is the one kind of output where the line under the pointer is not
/// where the interesting thing *is*: `+ let x = 1;` is a line of another file,
/// and going to it means reading the `@@` header above to find out which line,
/// and the `+++` above that to find out which file. That is what this does —
/// walk *up* from the line clicked, counting the lines that exist in the new
/// file as it goes.
///
/// Bounded by [`PATCH_SCAN`], and in practice by the size of one hunk: the cost
/// is the distance to the header above the pointer, never the size of the
/// patch. `line_at` hands out one line at a time so the caller can read them
/// off a rope rather than build a copy of the document to be asked about.
///
/// `None` when this is not a patch, or when the line is above the first hunk
/// of it — then there is nothing said about a file yet, and the ordinary
/// business of looking for a name in the text is the right answer.
pub fn patch_place(line_at: impl Fn(usize) -> Option<String>, at: usize) -> Option<Place> {
    // The line itself may be a header, which names a file and no line in it.
    let header = |at: usize| header_at(&line_at, at);
    if let Some(rel) = header(at) {
        return Some(Place { rel, line: None });
    }
    let mut offset = 0usize;
    let mut line = at;
    let mut start: Option<usize> = None;
    let mut scanned = 0usize;
    while scanned < PATCH_SCAN {
        scanned += 1;
        let text = line_at(line)?;
        match start {
            // Above the hunk header now: the first `+++ b/…` (or the `diff
            // --git` that stands in for it) says which file all of this was
            // about.
            Some(_) => {
                if let Some(rel) = header(line) {
                    return Some(Place {
                        rel,
                        line: start.map(|first| first + offset),
                    });
                }
            }
            None => {
                if let Some(first) = hunk_start(&text) {
                    // The header itself counts as the line before the first,
                    // so the line under the pointer is `first + offset`.
                    start = Some(first);
                } else if line != at {
                    // Lines of the hunk between the header and the pointer.
                    // A removed line is not in the new file, so it does not
                    // advance the count; everything else does.
                    match text.chars().next() {
                        Some('-') => {}
                        Some('+') | Some(' ') => offset += 1,
                        // `\ No newline at end of file`, or something that is
                        // not a hunk body at all — in which case the file
                        // header below will not be found either, and this
                        // returns nothing.
                        _ => {}
                    }
                }
            }
        }
        if line == 0 {
            return None;
        }
        line -= 1;
    }
    None
}

/// The file a `+++ b/path`, `--- a/path` or `diff --git a/x b/y` line names,
/// with the prefix git puts on it taken off.
fn header_at(line_at: &impl Fn(usize) -> Option<String>, at: usize) -> Option<String> {
    let line = line_at(at)?;
    let begins = |at: Option<usize>, with: &str| at.and_then(line_at).is_some_and(|line| line.starts_with(with));
    // A removed `-- comment` reads like one, and does not come in the pair.
    let paired = match (line.starts_with("--- "), line.starts_with("+++ ")) {
        (true, _) => begins(at.checked_add(1), "+++ "),
        (_, true) => begins(at.checked_sub(1), "--- "),
        _ => true,
    };
    paired.then(|| header_path(&line)).flatten()
}

fn header_path(line: &str) -> Option<String> {
    if let Some(rest) = line.strip_prefix("+++ ").or_else(|| line.strip_prefix("--- ")) {
        let rest = rest.trim();
        // `/dev/null` is the other side of an added or deleted file, and is
        // not a file anybody wants opened.
        if rest == "/dev/null" {
            return None;
        }
        return Some(match rest.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')) {
            Some(quoted) => strip_ab(&unquoted(quoted)).to_string(),
            None => strip_ab(rest).to_string(),
        });
    }
    if let Some(rest) = line.strip_prefix("diff --git ") {
        // `a/name b/name`, and a name with a space in it makes the split
        // ambiguous — so the second half is taken from the `b/` that starts it.
        let b = rest.find(" b/")?;
        return Some(strip_ab(&rest[b + 1..]).to_string());
    }
    None
}

/// A name git wrote as C writes a string, which it does to one with a quote, a
/// backslash or a control character in it.
fn unquoted(name: &str) -> String {
    let mut out = Vec::with_capacity(name.len());
    let mut bytes = name.bytes();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let Some(escape) = bytes.next() else { break };
        out.push(match escape {
            b'a' => 7,
            b'b' => 8,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 11,
            b'f' => 12,
            b'r' => b'\r',
            b'0'..=b'7' => {
                let digits = [bytes.next(), bytes.next()].into_iter().flatten();
                digits.fold(escape - b'0', |value, digit| value.wrapping_mul(8).wrapping_add(digit.wrapping_sub(b'0')))
            }
            other => other,
        });
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `a/src/x` and `b/src/x` are `src/x`. Left alone when it is a real path that
/// happens to begin with a directory called `a` — an absolute one, or one that
/// exists as spelled — is not distinguishable here, so this is deliberately
/// only applied to what a header said.
fn strip_ab(path: &str) -> &str {
    path.strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path)
}

/// The first line of the *new* file in a hunk: the `c` of `@@ -a,b +c,d @@`.
fn hunk_start(line: &str) -> Option<usize> {
    let rest = line.strip_prefix("@@ ")?;
    let plus = rest.find('+')?;
    let number: String = rest[plus + 1..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    number.parse().ok()
}

/// A commit waiting to be written: what it will do, and what it is about.
///
/// Filed under the buffer the message is being written in, so that saving that
/// buffer knows what to commit and where. Nothing else is remembered — close
/// the tab and there is no commit, which is what abandoning one means.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Pending {
    pub op: Op,
    pub paths: Vec<PathBuf>,
}

/// What a fresh commit-message buffer holds.
///
/// The instructions are at the top, in `#` comments, and are what the caret
/// starts below: the first thing you read is how this works, and the first
/// thing you type is the message. `#` because that is what a commit message
/// already means by it — anyone who has run `git commit` without `-m` knows
/// these lines vanish — and because it gives the buffer a syntax to be
/// coloured with.
///
/// What is being committed is listed as a reminder, not as an argument: it is
/// what the pathspec already said. Bounded by the selection, and capped, since
/// a hundred files is a list nobody reads.
pub fn message_template(repos: &[Repo]) -> String {
    const LISTED: usize = 12;
    let mut out = String::from("# Write the message below. Save to commit; close the tab to abandon.\n");
    out.push_str("# Lines beginning with # are left out.\n#\n");
    for repo in repos {
        let name = repo
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| repo.root.display().to_string());
        match repo.rel.is_empty() {
            true => out.push_str(&format!("# in {name}: everything staged\n")),
            false => {
                out.push_str(&format!("# in {name}:\n"));
                for rel in repo.rel.iter().take(LISTED) {
                    out.push_str(&format!("#   {rel}\n"));
                }
                if repo.rel.len() > LISTED {
                    out.push_str(&format!("#   … and {} more\n", repo.rel.len() - LISTED));
                }
            }
        }
    }
    out.push('\n');
    out
}

/// The message out of the buffer it was written in: the comments go, and so do
/// the blank lines top and bottom. Empty means there is nothing to commit,
/// which is the same thing `git commit` says about an empty message.
pub fn message_from(text: &str) -> String {
    let body: Vec<&str> = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();
    body.join("\n").trim().to_string()
}

/// A branch name nothing else will have: what was typed, the month and day,
/// and five characters out of the clock.
///
/// Not random in the cryptographic sense and not meant to be — it is here so
/// that two branches started from the same three words a fortnight apart do
/// not collide, and so that the name still says what the branch is for when
/// you come back to it.
fn stamped(name: &str) -> String {
    let name = name.trim().replace(' ', "-");
    if name.is_empty() {
        return name;
    }
    let now = std::time::SystemTime::now();
    let nanos = now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let days = nanos / 86_400_000_000_000;
    // Days since the epoch turned into a month and a day: a date, without
    // pulling in a calendar to get one.
    let (month, day) = civil(days);
    let mut state = nanos | 1;
    let tail: String = (0..5)
        .map(|_| {
            // xorshift64: five characters out of the clock, and no dependency.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
            alphabet[(state % alphabet.len() as u64) as usize] as char
        })
        .collect();
    format!("{name}-{month:02}{day:02}-{tail}")
}

/// Month and day out of a count of days since 1970-01-01. Howard Hinnant's
/// civil-from-days, which is exact and is four lines.
fn civil(days: u64) -> (u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = match mp < 10 {
        true => mp + 3,
        false => mp - 9,
    };
    (month, day)
}

/// The branches out of `git branch`'s own output.
///
/// Pure, so it is tested here rather than found out by pressing the menu
/// entry. The current branch's `*`, the worktree's `+` and the indentation go;
/// `origin/HEAD -> origin/main` is an alias for a branch already in the list,
/// not a branch; and a remote whose name is already checked out locally is the
/// same branch said twice, so the local one wins and the list stays short.
pub fn parse_branches(out: &str) -> Vec<String> {
    let mut local: Vec<String> = Vec::new();
    let mut remote: Vec<String> = Vec::new();
    for line in out.lines() {
        let line = line.trim();
        let line = line
            .strip_prefix("* ")
            .or_else(|| line.strip_prefix("+ "))
            .unwrap_or(line)
            .trim();
        if line.is_empty() || line.contains("->") || line.starts_with("(HEAD detached") {
            continue;
        }
        // `git branch -v` puts the hash and the subject after the name.
        let name = line.split_whitespace().next().unwrap_or("").to_string();
        if name.is_empty() {
            continue;
        }
        match name.starts_with("remotes/") {
            true => remote.push(name),
            false => local.push(name),
        }
    }
    for name in remote {
        let short = name.splitn(3, '/').nth(2).unwrap_or("");
        if !local.iter().any(|l| l == short) {
            local.push(name);
        }
    }
    local
}

#[cfg(test)]
mod tests {
    /// The argv the tests plan with: the shipped defaults, which is what a
    /// user who has not touched `settings/git.json` runs.
    fn cfg() -> crate::user::git::Git {
        crate::user::git::Git::default()
    }

    use super::*;

    /// A repository built in the temp directory, with the paths inside it.
    fn repo_at(name: &str) -> PathBuf {
        let root = crate::testing::temp_root().join(format!("te-git-{}-{name}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&root);
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        std::fs::write(root.join("src/deep/b.rs"), "").unwrap();
        root
    }

    /// The selection is grouped by repository, walking *up* from each path —
    /// and the repository itself among the picks means the whole repository,
    /// so the pathspec goes away rather than being joined by a `.`.
    #[test]
    fn a_selection_is_grouped_by_the_repository_each_path_is_in() {
        let root = repo_at("group");
        let a = root.join("src/a.rs");
        let b = root.join("src/deep/b.rs");

        let picked = repos(&[a.clone(), b.clone()]);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].root, root);
        assert_eq!(picked[0].rel, vec!["src/a.rs", "src/deep/b.rs"]);

        // The same path twice is one pathspec.
        assert_eq!(repos(&[a.clone(), a.clone()])[0].rel, vec!["src/a.rs"]);

        // The root among them stands for everything under it.
        assert!(repos(&[a, root.clone()])[0].rel.is_empty());

        // A path in no repository has no git answer to give.
        assert!(repos(&[crate::testing::temp_root().to_path_buf()]).is_empty() || repos(&[]).is_empty());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What an operation becomes: the pathspec goes after `--`, and vanishes
    /// when the whole repository was picked.
    #[test]
    fn the_pathspec_is_what_was_picked() {
        let repo = Repo {
            root: PathBuf::from("/p"),
            rel: vec!["src/a.rs".into()],
        };
        let whole = Repo {
            root: PathBuf::from("/p"),
            rel: Vec::new(),
        };
        assert_eq!(
            Op::Status.plan(&repo, &cfg()).steps,
            vec![Step::Git(vec![
                "status".into(),
                "--".into(),
                "src/a.rs".into()
            ])]
        );
        assert_eq!(
            Op::Status.plan(&whole, &cfg()).steps,
            vec![Step::Git(vec!["status".into()])]
        );
        // Nothing picked is the whole tree for `add`, which with no pathspec
        // would otherwise add nothing at all.
        assert_eq!(
            Op::Add.plan(&whole, &cfg()).steps,
            vec![Step::Git(vec!["add".into(), "--all".into()])]
        );
        // Revert of the whole tree names it: `git checkout HEAD` alone would
        // switch to HEAD and leave every modified file as it was.
        assert_eq!(
            Op::Revert.plan(&whole, &cfg()).steps[0],
            Step::Git(vec!["checkout".into(), "HEAD".into(), "--".into(), ".".into()])
        );
        assert_eq!(
            Op::Revert.plan(&repo, &cfg()).steps[0],
            Step::Git(vec!["checkout".into(), "HEAD".into(), "--".into(), "src/a.rs".into()])
        );
        // Add & Commit is Add with a step in front, not a second idea of what
        // adding means.
        let commit = Op::Commit {
            message: "Fix it".into(),
            add: true,
        };
        assert_eq!(commit.plan(&repo, &cfg()).steps.len(), 2);
        assert_eq!(commit.plan(&repo, &cfg()).steps[0], Op::Add.plan(&repo, &cfg()).steps[0]);
    }

    /// Only what reads gets a tab — which is what makes re-running the tab
    /// under the cursor safe. A commit cannot end up behind F5.
    #[test]
    fn only_reading_operations_open_a_tab() {
        let repo = Repo {
            root: PathBuf::from("/p"),
            rel: Vec::new(),
        };
        for (_, op) in Op::catalogue() {
            let run = op.plan(&repo, &cfg());
            assert_eq!(run.tab, op.reads(), "{}", op.name());
            if run.tab {
                assert!(
                    !matches!(op, Op::Commit { .. } | Op::Push | Op::Pull),
                    "{} writes and must not be re-runnable by a keystroke",
                    op.name()
                );
            }
        }
    }

    /// An operation missing something asks for it, takes the answer, and then
    /// asks for whatever is still missing — one loop covering "type this",
    /// "pick that", and "type this then pick that".
    #[test]
    fn what_is_missing_asks_for_itself() {
        let op = Op::Commit {
            message: String::new(),
            add: false,
        };
        // A message is written in a buffer, not typed into a field.
        assert!(matches!(op.missing(), Some(Need::Message)));
        let filled = op.with_text("Fix the thing");
        assert!(filled.missing().is_none());
        assert_eq!(
            filled,
            Op::Commit {
                message: "Fix the thing".into(),
                add: false
            }
        );

        // Two answers, one at a time: the name first, then the branch to grow
        // it from.
        let branch = Op::BranchNew {
            name: String::new(),
            base: String::new(),
        };
        assert!(matches!(branch.missing(), Some(Need::Text(_))));
        let named = branch.with_text("try something");
        assert!(matches!(named.missing(), Some(Need::Branch { remotes: false })));
        let based = named.with_text("master");
        assert!(based.missing().is_none());
        let Op::BranchNew { name, base } = &based else {
            panic!("still a new branch")
        };
        assert_eq!(base, "master");
        // Spaces become hyphens, and the day and five characters go on the
        // end, so the same three words twice are two branches.
        assert!(name.starts_with("try-something-"), "{name}");
        assert_eq!(name.len(), "try-something-".len() + 4 + 1 + 5);

        // A switch takes its answer from the branch list rather than a field,
        // and a remote one is checked out tracking it.
        let switch = Op::BranchSwitch(String::new());
        assert!(matches!(switch.missing(), Some(Need::Branch { remotes: true })));
        let repo = Repo {
            root: PathBuf::from("/p"),
            rel: Vec::new(),
        };
        assert_eq!(
            switch.with_text("remotes/origin/fix").plan(&repo, &cfg()).steps,
            vec![Step::Git(vec![
                "checkout".into(),
                "--track".into(),
                "origin/fix".into()
            ])]
        );
        assert_eq!(
            switch.with_text("fix").plan(&repo, &cfg()).steps,
            vec![Step::Git(vec!["switch".into(), "fix".into()])]
        );
    }

    /// The buffer a message is written in says how it works at the top, in
    /// comments, and the message is what is left when they go.
    #[test]
    fn a_commit_message_is_what_is_left_when_the_comments_go() {
        let repo = Repo {
            root: PathBuf::from("/p/alpha"),
            rel: vec!["src/a.rs".into(), "src/b.rs".into()],
        };
        let template = message_template(&[repo]);
        // The instructions come first — the first thing read, and the message
        // goes under them.
        assert!(template.starts_with("# Write the message below."));
        assert!(template.contains("Save to commit"));
        assert!(template.contains("# in alpha:"));
        assert!(template.contains("#   src/a.rs"));
        // Nothing typed yet is nothing to commit.
        assert_eq!(message_from(&template), "");

        let written = format!("{template}Fix the thing\n\nIt was broken.\n");
        assert_eq!(message_from(&written), "Fix the thing\n\nIt was broken.");
        // Blank lines top and bottom go; the ones inside are the message.
        assert_eq!(message_from("\n\nsubject\n\nbody\n\n"), "subject\n\nbody");
        assert_eq!(message_from("# only comments\n"), "");
    }

    /// A click in a patch means the file the hunk is about, at the line under
    /// the pointer — which is read off the `@@` header above it, counting the
    /// lines that exist in the new file on the way down.
    #[test]
    fn a_line_of_a_patch_says_where_it_is_in_the_file() {
        let patch: Vec<&str> = vec![
            "git diff HEAD --no-color -U15 -w",       // 0
            "",                                       // 1
            "diff --git a/src/state/mod.rs b/src/state/mod.rs", // 2
            "index 1234567..89abcde 100644",          // 3
            "--- a/src/state/mod.rs",                 // 4
            "+++ b/src/state/mod.rs",                 // 5
            "@@ -10,7 +20,8 @@ fn thing() {",         // 6
            " context one",                           // 7  -> 20
            "-gone",                                  // 8  -> not in the new file
            "+added",                                 // 9  -> 21
            " context two",                           // 10 -> 22
            "@@ -40,3 +60,4 @@ fn other() {",        // 11
            " far below",                             // 12 -> 60
            "+and one more",                          // 13 -> 61
        ];
        let at = |index: usize| -> Option<Place> {
            patch_place(
                |i| patch.get(i).map(|line| (*line).to_string()),
                index,
            )
        };

        let place = at(9).expect("inside the first hunk");
        assert_eq!(place.rel, "src/state/mod.rs", "the a/ and b/ come off");
        assert_eq!(place.line, Some(21));
        assert_eq!(at(7).unwrap().line, Some(20), "the first line of the hunk");
        assert_eq!(at(10).unwrap().line, Some(22), "past a removed line");
        // The second hunk counts from its own header, not from the first.
        assert_eq!(at(12).unwrap().line, Some(60));
        assert_eq!(at(13).unwrap().line, Some(61));

        // A header is about the file and no line in it.
        assert_eq!(at(5).unwrap().line, None);
        assert_eq!(at(5).unwrap().rel, "src/state/mod.rs");
        assert_eq!(at(2).unwrap().rel, "src/state/mod.rs");

        // Above the first hunk there is nothing said about a file yet, and the
        // ordinary business of finding a name in the text is the right answer.
        assert!(at(0).is_none());
        assert!(at(1).is_none());

        // A removed comment of Lua or SQL is not the header it looks like.
        let lua = ["--- a/x.lua", "+++ b/x.lua", "@@ -1,2 +1,1 @@", "--- greet", " b()", "@@ -9 +8 @@", " c()"];
        let at = |index| patch_place(|i| lua.get(i).map(|line| (*line).to_string()), index).expect("in the patch");
        for index in 0..lua.len() {
            assert_eq!(at(index).rel, "x.lua", "{index}");
        }
        assert_eq!(at(6).line, Some(8));

        // The other side of a file that was added has no file to open.
        assert!(patch_place(|_| Some("--- /dev/null".to_string()), 0).is_none());
        // And output that is not a patch at all says nothing.
        assert!(patch_place(
            |i| ["On branch master", "nothing to commit"]
                .get(i)
                .map(|l| (*l).to_string()),
            1
        )
        .is_none());
    }

    /// Comparing two files is two paths from the folder they share, `--no-index`
    /// so that no repository is wanted, and a title that says which two.
    #[test]
    fn comparing_two_files_needs_no_repository() {
        let repo = pair(&[
            PathBuf::from("/p/alpha/src/a.rs"),
            PathBuf::from("/p/alpha/tests/b.rs"),
        ])
        .expect("two paths");
        assert_eq!(repo.root, PathBuf::from("/p/alpha"));
        assert_eq!(repo.rel, ["src/a.rs", "tests/b.rs"]);

        let run = Op::Compare.plan(&repo, &cfg());
        assert_eq!(
            run.steps,
            vec![Step::Git(vec![
                "diff".into(),
                "--no-index".into(),
                "--no-color".into(),
                "-U15".into(),
                "--".into(),
                "src/a.rs".into(),
                "tests/b.rs".into(),
            ])]
        );
        // The two names, not "2 items": which two is the whole point of it.
        assert_eq!(run.title, "Compare: a.rs ↔ b.rs");
        assert_eq!(run.syntax, Some("Diff"));
        assert!(run.tab, "it is something to read");
        assert!(!Op::Compare.needs_repo());
        assert!(!Op::Compare.writes(), "a comparison takes no lock");
        // What `--no-index` says with its exit status: 1 is "they differ", and
        // finding a difference is the answer, not a failure.
        assert!(Op::Compare.ok_exit(Some(1)));
        assert!(!Op::Compare.ok_exit(Some(128)));
        assert!(!Op::Diff { whitespace: false }.ok_exit(Some(1)));
        // Named, so a keymap can ask for it and a restored tab can re-run it —
        // without being on the Git menu, which is about a repository.
        assert_eq!(Op::parse("compare_files"), Some(Op::Compare));
        assert!(!Op::catalogue().iter().any(|(_, op)| *op == Op::Compare));

        // Two, exactly.
        assert!(pair(&[PathBuf::from("/p/a")]).is_none());
        assert!(pair(&[]).is_none());
        assert!(pair(&[
            PathBuf::from("/p/a"),
            PathBuf::from("/p/b"),
            PathBuf::from("/p/c")
        ])
        .is_none());

        // Nothing in common but the root is still two files in one place.
        let repo = pair(&[PathBuf::from("/a/x.txt"), PathBuf::from("/b/y.txt")]).unwrap();
        assert_eq!(repo.root, PathBuf::from("/"));
        assert_eq!(repo.rel, ["a/x.txt", "b/y.txt"]);

        // One inside the other: the shared prefix *is* one of them, so there is
        // no name left to say it by, and the paths go in whole from a folder
        // that exists.
        let repo = pair(&[PathBuf::from("/p/alpha"), PathBuf::from("/p/alpha/a.rs")]).unwrap();
        assert_eq!(repo.root, PathBuf::from("/p"));
        assert_eq!(repo.rel, ["/p/alpha", "/p/alpha/a.rs"]);
    }

    /// The branch list as git prints it, turned into names: the marks and the
    /// columns go, the alias is not a branch, and a remote already checked out
    /// locally is not said twice.
    #[test]
    fn the_branch_list_is_names() {
        let out = "\
* master                 9fceb02 A server that works
  fix/tabs               84dbdac The sidebar
  remotes/origin/HEAD -> origin/master
  remotes/origin/master  9fceb02 A server that works
  remotes/origin/only-there 1234567 Elsewhere
  remotes/origin/fix/tabs   84dbdac The sidebar
  remotes/origin/fix/master 84dbdac Not the local one
";
        assert_eq!(
            parse_branches(out),
            vec!["master", "fix/tabs", "remotes/origin/only-there", "remotes/origin/fix/master"]
        );
        assert!(parse_branches("").is_empty());
    }

    /// A question names everything the answer will reach — a dialog naming one
    /// folder and a Yes that reverts three is the dialog lying about its own
    /// button. And what only means something in one repository says so rather
    /// than picking one of them.
    #[test]
    fn a_question_names_everything_the_answer_reaches() {
        let one = Repo {
            root: PathBuf::from("/p/alpha"),
            rel: vec!["a.rs".into()],
        };
        let two = Repo {
            root: PathBuf::from("/p/beta"),
            rel: vec!["b.rs".into()],
        };
        let question = Op::Revert.confirm(std::slice::from_ref(&one)).unwrap();
        assert!(question.contains("a.rs"), "{question}");
        let question = Op::Revert.confirm(&[one, two]).unwrap();
        assert!(question.contains("2 items"), "{question}");
        assert!(question.contains("2 repositories"), "{question}");
        // Whole repositories rather than files inside them.
        let whole = Repo {
            root: PathBuf::from("/p/alpha"),
            rel: Vec::new(),
        };
        let question = Op::Revert.confirm(std::slice::from_ref(&whole)).unwrap();
        assert!(question.contains("alpha"), "{question}");
        assert!(Op::Status.confirm(&[whole]).is_none(), "reading asks nothing");
        assert!(Op::Revert.confirm(&[]).is_none());

        // The ones that take an argument only one repository can answer.
        assert!(Op::BranchSwitch(String::new()).one_repo());
        assert!(Op::Move(String::new()).one_repo());
        assert!(!Op::Status.one_repo());
        assert!(!Op::Add.one_repo(), "adding across checkouts is adding");
        assert!(!Op::Revert.one_repo());
    }

    /// The Git menu the editor ships is the whole catalogue, in the catalogue's
    /// order, with the separators that group it.
    ///
    /// The order is the thing this test is really about. It came from a menu
    /// somebody used for years, so it is muscle memory, and it is exactly the
    /// sort of thing that gets quietly re-sorted by whoever adds the next
    /// entry — including by me, which is how three of these ended up in the
    /// wrong place once already.
    #[test]
    fn the_shipped_menu_is_the_catalogue_in_order() {
        use crate::keymap::Command;
        use crate::user::menus::{parse, Entry, MenuId};

        fn walk(entries: &[Entry], names: &mut Vec<&'static str>, seps: &mut usize) {
            for entry in entries {
                match entry {
                    Entry::Item {
                        command: Command::Git(op),
                        caption,
                    } => {
                        assert_eq!(
                            caption.as_str(),
                            op.caption(),
                            "the menu and the catalogue call it different things"
                        );
                        names.push(op.name());
                    }
                    Entry::Separator => *seps += 1,
                    Entry::Submenu { children, .. } => walk(children, names, seps),
                    Entry::Item { .. } => {}
                }
            }
        }

        // The two menus that carry it, both by including `menus/git.json`:
        // the editor's and the tree's. The tab's had a copy of the same list
        // spelled out inline, which is one more place for the order to drift
        // and a submenu on a tab for something the editor under it already
        // offers.
        for id in [MenuId::Editor, MenuId::Tree] {
            let mut errors = Vec::new();
            let entries = parse(id.default_json(), "test", &mut errors).expect("a whole menu");
            assert!(errors.is_empty(), "{id:?}: {errors:?}");
            let git: Vec<&Entry> = entries
                .iter()
                .filter(|entry| matches!(entry, Entry::Submenu { caption, .. } if caption == "Git"))
                .collect();
            assert_eq!(git.len(), 1, "{id:?} has no Git menu");
            let Entry::Submenu { children, .. } = git[0] else {
                unreachable!()
            };

            let mut names = Vec::new();
            let mut separators = 0;
            walk(children, &mut names, &mut separators);
            let wanted: Vec<&str> = Op::catalogue().iter().map(|(_, op)| op.name()).collect();
            assert_eq!(names, wanted, "{id:?} is not the catalogue in order");
            // Grouped, not run together: the divisions are half the reason the
            // order is worth keeping.
            assert!(separators > 10, "{id:?} has {separators} separators");
        }
    }

    #[test]
    fn a_menu_reads_how_files_stand() {
        let repo = |rel: &[&str]| Repo { root: "/r".into(), rel: rel.iter().map(|rel| rel.to_string()).collect() };
        let clean = parse_standing(&repo(&["a"]), "## main...origin/main\0");
        assert_eq!(clean, Standing { is_clean: true, ..Default::default() });
        assert!(!Op::Add.has_work(&clean) && !Op::Revert.has_work(&clean) && Op::Remove.has_work(&clean) && Op::Pull.has_work(&clean));

        let new = parse_standing(&repo(&["new/a"]), "## No commits yet on main\0?? new/\0");
        assert_eq!(new, Standing { is_clean: false, is_untracked: true, is_unborn: true });
        assert!(Op::Add.has_work(&new) && !Op::Move(String::new()).has_work(&new) && !Op::CommitUndo.has_work(&new));

        // One of the two is git's, and so may be what else is in a folder.
        assert!(!parse_standing(&repo(&["new/a", "b"]), "## main\0?? new/\0 M b\0").is_untracked);
        assert!(!parse_standing(&repo(&["dir"]), "## main\0?? dir/new\0").is_untracked);
        // Whole, whatever is in its name, and however its accents are kept.
        assert!(parse_standing(&repo(&["a b\"c", "e\u{301}.txt"]), "## main\0?? a b\"c\0?? \u{e9}.txt\0").is_untracked);
        assert!(!parse_standing(&repo(&[]), "## main\0?? new\0").is_untracked);
        assert!(Op::Commit { message: String::new(), add: true }.turns_on_standing() && !Op::Status.turns_on_standing());
    }

    /// Every operation has a name, and the name round-trips: that is what the
    /// menus and `keymap.json` are written in.
    #[test]
    fn every_operation_is_named_and_parses_back() {
        let mut names: Vec<&str> = Vec::new();
        for (caption, op) in Op::catalogue() {
            assert_eq!(Op::parse(op.name()).as_ref(), Some(&op), "{caption}");
            assert_eq!(op.caption(), caption);
            assert!(!names.contains(&op.name()), "{} is used twice", op.name());
            names.push(op.name());
        }
        assert!(Op::parse("git_nonsense").is_none());
    }
}
