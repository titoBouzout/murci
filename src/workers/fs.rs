//! Filesystem worker: directory listing, file IO, watching and project search.
//! The UI thread never calls into `std::fs` — every request here is
//! fire-and-forget and comes back as an `Action`.

#[cfg(windows)]
pub(crate) mod junction;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use ignore::WalkBuilder;
use notify::event::{AccessKind, AccessMode, ModifyKind, RenameMode};
use notify::{EventKind, RecommendedWatcher, RecursiveMode};
use ropey::Rope;
use notify_debouncer_full::{new_debouncer_opt, DebounceEventResult, DebouncedEvent, Debouncer, NoCache};

use crate::state::action::Action;
use crate::state::paths::slashed;
use crate::state::progress::{Ended, Reporter, Work};
use crate::state::filetree::{DirListing, FsEntry, Unlisted};
use crate::state::found::{self, FileHits, LeftOut};
use crate::state::haystack::composed;
use crate::user::find::Limits;
use crate::state::needle::{Matching, Place};
use crate::state::shelf::{Match, Reach};
use crate::workers::anything::SAY_EVERY;
use crate::workers::check::{Checker, Id};
use crate::workers::delete;
use crate::disk::is_one;
use crate::workers::disks::Disks;
use crate::workers::lsp::Touch;

/// Who wants a directory watched. There is one watcher for the whole
/// application, and every module that cares about the filesystem declares a
/// scope of its own: the sidebar wants the folders it shows, the editor wants
/// the folders its open files live in. The worker watches the *union*, so a
/// folder two scopes want is one inotify watch, and collapsing it in the
/// sidebar does not blind the editor to changes in it.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub enum WatchScope {
    /// The directories the file tree shows: roots plus what is expanded.
    Tree,
    /// The folders above a root that is not on the disk, for it coming back.
    Missing,
    /// The directories containing open documents.
    Docs,
    /// The `.git` directory of each repository with a file open in it — one
    /// watch, for one file in it: `HEAD`. A branch switched from a terminal is
    /// a write to that file, and without this the status line goes on naming
    /// the branch you were on until something else happens to ask.
    Repos,
    /// The user folder and every folder inside it, watched for the whole run,
    /// so a file edited anywhere takes effect without a restart.
    User,
}

/// What a scope asks for: folders, and the files in them it is about.
type Wanted = (Vec<PathBuf>, Vec<PathBuf>);

impl WatchScope {
    /// Whether everything inside the directories this scope names is worth
    /// hearing about, or only the files it named alongside them.
    ///
    /// The tree draws a folder's *contents*: a file appearing in one, or going
    /// away, or being renamed, changes what is on screen whether or not
    /// anything here has it open, so every child of a shown folder counts. The
    /// user folder is the same for a different reason — a colour scheme dropped
    /// in has a name nobody here knows in advance.
    ///
    /// The others watch a folder to hear about the few files they named: the
    /// documents that are open, a repository's `HEAD`. Whatever else is written
    /// in those folders — a build's output beside an open file, the index git
    /// rewrites on every `git status` — is somebody else's business, and it
    /// stops at the watcher rather than crossing to the UI thread to be
    /// looked up, filtered and thrown away.
    fn whole(self) -> bool {
        matches!(self, WatchScope::Tree | WatchScope::User)
    }
}

pub enum FsRequest {
    ListDir(PathBuf, crate::state::filetree::Order),
    /// Every folder inside this one: the user folder, which is followed whole.
    FoldersIn(PathBuf),
    /// Read a file into a tab. `binary` says whether a file with a NUL in it
    /// is wanted anyway — the answer is a preference, and it is passed with the
    /// request rather than checked here so that a 4GB disk image nobody asked
    /// to see is never turned into a `String` at all.
    /// `config` is whether its project's `.editorconfig` has a say in what
    /// bytes that could be anything are read as.
    ReadFile { path: PathBuf, binary: bool, wanted: Option<crate::state::encoding::Wanted>, config: bool },
    /// Look again at a picture that is open. One half written says nothing: the
    /// rest of it is another change.
    ReadPicture(PathBuf),
    /// What the `.editorconfig` files above it say of a file.
    ReadConfig(PathBuf),
    /// Re-read a file that is already open, for a revert or an outside change.
    ///
    /// `known` is what the buffer last agreed with the disk on — the mark of
    /// the text this editor read from or wrote to that path. A read that comes
    /// back with the same mark is answered with silence: the notification was
    /// a write of the same bytes, or a second event about the one write, and
    /// there is nothing for the UI thread to be told. `None` forces the answer,
    /// which is what a revert asks for — there the buffer differs from the disk
    /// on purpose, and the disk is what is wanted.
    ///
    /// `asked` is whether somebody is waiting for the answer. A read that came
    /// from a notification and finds the file gone says nothing — the deletion
    /// is the tree's news, not an error to put in front of the person who
    /// deleted it — while a revert reports what went wrong, because it was
    /// asked for and an answer is expected.
    ///
    /// `was` is what the buffer held: what the answer is compared with, and for
    /// a file that may have been turned into UTF-8 since; see `now_utf8`.
    ReloadFile {
        path: PathBuf,
        binary: bool,
        encoding: Option<crate::state::encoding::Enc>,
        was: Option<Rope>,
        known: Option<u64>,
        asked: bool,
    },
    /// The same read, for a buffer that has been edited here: the file is not
    /// followed, it is *asked about*, and only when it really differs from what
    /// the buffer and it last agreed on. The text is not sent — the question is
    /// "was there a change", and the answer that loses nothing is the default,
    /// so the reload it might lead to is a second read of a file the user has
    /// by then had time to change again.
    CheckFile { path: PathBuf, binary: bool, encoding: Option<crate::state::encoding::Enc>, known: Option<u64> },
    /// Read a file for its mark alone, and say nothing else about it.
    ///
    /// For a buffer that was put back from the session with work in it that was
    /// never saved: the disk is deliberately not read into it — what the user
    /// had is what they get — but "has this file changed since?" has to be
    /// answerable, and it is not without knowing what the file held. Otherwise
    /// the first thing to ask is answered with a modal question about a file
    /// nobody touched.
    MarkFile { path: PathBuf, encoding: Option<crate::state::encoding::Enc> },
    /// `save` is the number the reply is matched by: two saves of one file are
    /// two replies, and each is about the text it was sent with.
    WriteFile { save: u64, path: PathBuf, text: Rope, encoding: Option<crate::state::encoding::Enc> },
    /// Delete a file a save made by mistake, if that is still all it is.
    TakeBack(Stray),
    /// The whole set of directories a scope wants watched, replacing whatever
    /// it asked for last. Declarative rather than incremental: the worker
    /// diffs it against what is installed, so no call site can leak a watch by
    /// forgetting to pair it with an unwatch.
    Watch {
        scope: WatchScope,
        dirs: Vec<PathBuf>,
        /// The files inside them this scope is actually watching for, when it
        /// is not watching for the whole folder. See `WatchScope::whole`.
        files: Vec<PathBuf>,
    },
    /// Tear every watch down and install the union again. A directory that was
    /// deleted and recreated has the same path and a different inode, so the
    /// watch on it is dead even though nothing about the set has changed.
    Rewatch,
    /// Look at this disk over and over instead: no watch will tell of it.
    Check,
    /// Whether the user is in one of the windows. See `Checker::attend`.
    Attend(bool),
    /// A program of ours is about to start, and is told of it by the sender
    /// being dropped, or has ended. See [`FsHandle::quiet`].
    Quiet(Option<Sender<()>>),
    Create { path: PathBuf, dir: bool },
    /// Make a file a language server wants, holding what it says. Not opened:
    /// the user is in the file it was asked from.
    Make { path: PathBuf, edits: Vec<(crate::workers::lsp::Span, String)> },
    /// `replaces` a file that is there: never for who did not see it, as a
    /// language server.
    Rename { from: PathBuf, to: PathBuf, replaces: bool },
    Copy { from: PathBuf, to: PathBuf },
    /// Delete the lot: to the desktop's trash, or — once the user has been
    /// asked a second time — off the disk. The whole selection in one request
    /// so that the ones the trash refuses come back as one question rather
    /// than one per file.
    Remove {
        paths: Vec<PathBuf>,
        permanent: bool,
    },
    /// Search the contents of every file under these folders. Several,
    /// because a sidebar showing three folders is three folders being worked
    /// in, and a search of "the project" that walked one of them was a search
    /// that answered "no matches" about files on the screen.
    Search(Box<Search>),
    /// Which files under `root` are *called* something like this. A walk and a
    /// string compare per entry: no file is opened, which is what lets it
    /// answer over a tree a content search would still be reading.
    FindFiles {
        roots: Vec<PathBuf>,
        query: String,
        mode: Match,
        case: bool,
        /// Names to walk past, from `find.json`. A copy, taken when the search
        /// was asked for: a file edited mid-walk is the next question's answer
        /// rather than this one changing shape half way through.
        ignore: Vec<String>,
        generation: u64,
        /// The question the shelf is waiting for. The walk stops the moment
        /// this is not the generation it was sent with.
        asked: Asked,
    },
    /// Where the names under the carets actually are. A handful of `metadata`
    /// calls, which is why it rides the tree thread rather than queueing behind
    /// a 200 MB read: the user pressed a key and is waiting for a tab.
    Resolve {
        /// One group per name the user asked to open, each group the ways of
        /// reading that name in the order they deserve to be tried: the whole
        /// line first, then the part of it that was actually selected. The
        /// first that is really there wins and the rest are never looked at,
        /// so the fallback costs nothing when the first answer is right.
        specs: Vec<Vec<crate::state::paths::Spec>>,
        bases: Vec<PathBuf>,
        /// Suffixes to try when the name as written is not there — how an
        /// import that leaves the extension off is followed.
        extensions: Vec<String>,
    },
    /// The same question asked about one name, for the pointer resting on it:
    /// is there a file there, so that the run can underline itself. The run and
    /// the version it was read at ride along, because the answer means nothing
    /// without them — the pointer has moved on by the time it lands.
    Probe {
        spec: crate::state::paths::Spec,
        bases: Vec<PathBuf>,
        extensions: Vec<String>,
        view: crate::state::tab::TabId,
        start: usize,
        end: usize,
        version: u64,
    },
    /// The same about every name on a view's screen, which is what underlines
    /// them there.
    Names {
        view: crate::state::tab::TabId,
        from: crate::state::tab::NamesFrom,
        /// Each as the text spells it, and as it is looked for.
        names: Vec<(String, crate::state::paths::Spec)>,
        bases: Vec<PathBuf>,
        extensions: Vec<String>,
    },
    /// Splice a file nobody has open, at the runs a language server named.
    ///
    /// LSP-native coordinates, because that is what the answer is written in
    /// and there is no document here to turn them into offsets — which is the
    /// whole point: this is the road for the files a rename touches that are
    /// not open in the editor.
    Splice {
        path: PathBuf,
        edits: Vec<(crate::workers::lsp::Span, String)>,
        /// When the runs were worked out, where they were held since: a file
        /// written after that is left alone.
        since: Option<SystemTime>,
    },
    /// Read the file and diff it against `ours`, a buffer of it.
    DiffDisk { path: PathBuf, ours: Rope, encoding: Option<crate::state::encoding::Enc> },
    /// The first of `candidates` that is a file: what `from` switches to. A few
    /// `metadata` calls, on the tree thread, since a keystroke waits on it.
    Companion { from: PathBuf, candidates: Vec<PathBuf> },
    /// Which branch the repository containing `dir` is on. A walk *up* one
    /// path and one small read — never a `git` subprocess, and never anything
    /// proportional to the repository.
    GitHead(PathBuf),
    /// Which project a file is in, for a server of that language.
    FindProject { path: PathBuf, language: crate::syntax::Language },
    /// Where a word is written in a file, starting at a line: the read half
    /// of chasing a name in a language server's answer to a real position.
    ///
    /// An answer is composed text with no file behind it, so a word in it has
    /// no position to ask a server about. What it does have is a *declaration*
    /// the server named, and this reads the window of lines at it looking for
    /// the word — bounded by [`LOCATE_LINES`], because a declaration is a few
    /// lines and the file it is in may be a megabyte of type definitions — and
    /// in the comment above it, where a script writes its types.
    Locate {
        request: u64,
        path: PathBuf,
        line: usize,
        character: usize,
        word: String,
    },
    /// The documentation comment of the name at a place, for an answer about it.
    CommentAbove { request: u64, path: PathBuf, line: usize, character: usize },
    /// The first of these files that declares a name, and where in it.
    Declared { request: u64, paths: Vec<PathBuf>, word: String },
    /// The undo histories kept from last time. One bounded read, one decode
    /// and one `stat` per entry, asked for by the first undo in a tab whose
    /// stack is empty — never at startup, and never twice.
    UndoHistory,
    /// The place in a disk's queue of something that is about another disk as
    /// well. Whoever does it, the `Bulk`, is told when the queue gets here, and
    /// has what comes after it about the same paths.
    Crossing(Arc<Bulk>, Sender<()>),
}

/// Two queues, because they answer to different clocks. Listing a directory
/// and installing a watch are microseconds and the user is looking at the
/// result — expanding a folder must never queue behind reading a 200 MB file,
/// copying a tree or writing a save. Everything slow goes down `io`.
///
/// And each of them is a queue and a thread per disk, made when something is
/// first about it: nothing can call off a read of a disk that does not answer,
/// and it is only what else is about that disk that may wait for it.
#[derive(Clone)]
pub struct FsHandle {
    tree: Sender<FsRequest>,
    io: Sender<FsRequest>,
}

/// See [`FsHandle::quiet`].
pub struct Quiet {
    tree: Sender<FsRequest>,
    looking: Receiver<()>,
}

impl Quiet {
    /// Wait for the look there is to be over, before starting the program: not
    /// for long, as a disk may never answer. Not for the UI thread.
    #[must_use]
    pub fn wait(self) -> Quiet {
        let _ = self.looking.recv_timeout(Duration::from_millis(500));
        self
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        let _ = self.tree.send(FsRequest::Quiet(None));
    }
}

impl FsHandle {
    pub fn list_dir(&self, path: PathBuf, order: crate::state::filetree::Order) {
        let _ = self.tree.send(FsRequest::ListDir(path, order));
    }
    /// Answered once what was asked to be watched before it is.
    pub fn folders_in(&self, root: PathBuf) {
        let _ = self.tree.send(FsRequest::FoldersIn(root));
    }
    pub fn read_file(&self, path: PathBuf, binary: bool, wanted: Option<crate::state::encoding::Wanted>, config: bool) {
        let _ = self.io.send(FsRequest::ReadFile { path, binary, wanted, config });
    }
    pub fn read_picture(&self, path: PathBuf) {
        let _ = self.io.send(FsRequest::ReadPicture(path));
    }
    pub fn read_configs(&self, paths: Vec<PathBuf>) {
        for path in paths {
            let _ = self.io.send(FsRequest::ReadConfig(path));
        }
    }
    /// `known` is the mark of the text the buffer and the disk last agreed on;
    /// `None` says answer whatever the file holds. See `FsRequest::ReloadFile`.
    pub fn reload_file(&self, path: PathBuf, binary: bool, encoding: Option<crate::state::encoding::Enc>, was: Option<Rope>, known: Option<u64>) {
        let _ = self.io.send(FsRequest::ReloadFile { path, binary, encoding, was, known, asked: false });
    }
    /// Learn what a file holds without reading it into anything. See
    /// `FsRequest::MarkFile`.
    pub fn mark_file(&self, path: PathBuf, encoding: Option<crate::state::encoding::Enc>) {
        let _ = self.io.send(FsRequest::MarkFile { path, encoding });
    }
    /// The same read, asked for by a person: a revert, or the answer to "it
    /// changed on disk, reload it?". Whatever the file holds is what is wanted,
    /// and if it cannot be read that is worth saying.
    pub fn revert_file(&self, path: PathBuf, binary: bool, encoding: Option<crate::state::encoding::Enc>, was: Option<Rope>) {
        let _ = self.io.send(FsRequest::ReloadFile { path, binary, encoding, was, known: None, asked: true });
    }
    /// Is this file still what the buffer and it last agreed on? Answered only
    /// when it is not, with `FileDiffers` and no text. See `FsRequest::CheckFile`.
    pub fn check_file(&self, path: PathBuf, binary: bool, encoding: Option<crate::state::encoding::Enc>, known: Option<u64>) {
        let _ = self.io.send(FsRequest::CheckFile { path, binary, encoding, known });
    }
    pub fn write_file(&self, save: u64, path: PathBuf, text: Rope, encoding: Option<crate::state::encoding::Enc>) {
        let _ = self.io.send(FsRequest::WriteFile { save, path, text, encoding });
    }
    pub fn take_back(&self, stray: Stray) {
        let _ = self.io.send(FsRequest::TakeBack(stray));
    }
    /// Declare the directories `scope` wants watched — all of them, and only
    /// them. Each one is watched non-recursively: a recursive watch on a deep
    /// tree walks it to install the watches, which is exactly the multi-second
    /// stall this editor refuses to have.
    pub fn watch(&self, scope: WatchScope, dirs: Vec<PathBuf>, files: Vec<PathBuf>) {
        let _ = self.tree.send(FsRequest::Watch { scope, dirs, files });
    }
    /// Re-arm every watch without changing what is wanted.
    pub fn rewatch(&self) {
        let _ = self.tree.send(FsRequest::Rewatch);
    }
    /// Say that the user came to one of the windows, or left them all.
    pub fn attend(&self, here: bool) {
        let _ = self.tree.send(FsRequest::Attend(here));
    }
    /// Until it is dropped no folder is looked at, for a program that may move
    /// or delete some; and once the last is, all are, for what it changed.
    pub fn quiet(&self) -> Quiet {
        let (told, looking) = crossbeam_channel::bounded(0);
        let _ = self.tree.send(FsRequest::Quiet(Some(told)));
        Quiet { tree: self.tree.clone(), looking }
    }
    pub fn create(&self, path: PathBuf, dir: bool) {
        let _ = self.io.send(FsRequest::Create { path, dir });
    }
    pub fn make(&self, path: PathBuf, edits: Vec<(crate::workers::lsp::Span, String)>) {
        let _ = self.io.send(FsRequest::Make { path, edits });
    }
    pub fn rename(&self, from: PathBuf, to: PathBuf) {
        let _ = self.io.send(FsRequest::Rename { from, to, replaces: true });
    }
    /// The same, refused where something is there already.
    pub fn rename_to_new(&self, from: PathBuf, to: PathBuf) {
        let _ = self.io.send(FsRequest::Rename { from, to, replaces: false });
    }
    pub fn copy(&self, from: PathBuf, to: PathBuf) {
        let _ = self.io.send(FsRequest::Copy { from, to });
    }
    pub fn remove(&self, paths: Vec<PathBuf>, permanent: bool) {
        let _ = self.io.send(FsRequest::Remove { paths, permanent });
    }
    /// The walk reads `asked` between files and stops the moment it is not the
    /// generation it was sent with, so Stop stops a walk rather than only
    /// agreeing to ignore it.
    pub fn search(&self, search: Search) {
        let _ = self.io.send(FsRequest::Search(Box::new(search)));
    }
    /// `asked` is the shelf's own: it holds the generation that shelf is
    /// waiting for, and the walk stops the moment it is not the one it was sent
    /// with. One per search rather than one for the worker, because there is a
    /// tab per search and two of them may be walking at once.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    pub fn find_files(
        &self,
        roots: Vec<PathBuf>,
        query: String,
        mode: Match,
        case: bool,
        ignore: Vec<String>,
        generation: u64,
        asked: Asked,
    ) {
        let _ = self.io.send(FsRequest::FindFiles {
            roots,
            query,
            mode,
            case,
            ignore,
            generation,
            asked,
        });
    }
    /// Resolve the names pulled out from under the carets. One reply for the
    /// whole set, so a chord with eight carets is one action rather than eight.
    pub fn resolve(
        &self,
        specs: Vec<Vec<crate::state::paths::Spec>>,
        bases: Vec<PathBuf>,
        extensions: Vec<String>,
    ) {
        let _ = self.tree.send(FsRequest::Resolve {
            specs,
            bases,
            extensions,
        });
    }
    /// Ask about the one name the pointer is on. Coalesced in the worker: a
    /// pointer crossing a line of code asks about every word on it, and only
    /// the last of them is a question anybody is still waiting for.
    #[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
    pub fn probe(
        &self,
        spec: crate::state::paths::Spec,
        bases: Vec<PathBuf>,
        extensions: Vec<String>,
        view: crate::state::tab::TabId,
        start: usize,
        end: usize,
        version: u64,
    ) {
        let _ = self.tree.send(FsRequest::Probe {
            spec,
            bases,
            extensions,
            view,
            start,
            end,
            version,
        });
    }
    pub fn names(
        &self,
        view: crate::state::tab::TabId,
        from: crate::state::tab::NamesFrom,
        names: Vec<(String, crate::state::paths::Spec)>,
        bases: Vec<PathBuf>,
        extensions: Vec<String>,
    ) {
        let _ = self.tree.send(FsRequest::Names { view, from, names, bases, extensions });
    }
    /// Look for `word` in the lines at `from` in a file nobody has open. Down
    /// `io`: it is a read, and the pointer resting on a word can wait behind a
    /// save far more happily than a save can wait behind it.
    pub fn locate(&self, request: u64, path: PathBuf, line: usize, character: usize, word: String) {
        let _ = self.io.send(FsRequest::Locate { request, path, line, character, word });
    }
    /// Look for where `word` is declared in files nobody has open.
    pub fn declared(&self, request: u64, paths: Vec<PathBuf>, word: String) {
        let _ = self.io.send(FsRequest::Declared { request, paths, word });
    }
    pub fn comment_above(&self, request: u64, path: PathBuf, line: usize, character: usize) {
        let _ = self.io.send(FsRequest::CommentAbove { request, path, line, character });
    }
    /// Down `io`: it is a read of a file that may be megabytes, and the user
    /// pressing Ctrl+Z can wait for it far more happily than an expanding
    /// folder can wait behind it.
    pub fn undo_history(&self) {
        let _ = self.io.send(FsRequest::UndoHistory);
    }
    pub fn diff_disk(&self, path: PathBuf, ours: Rope, encoding: Option<crate::state::encoding::Enc>) {
        let _ = self.io.send(FsRequest::DiffDisk { path, ours, encoding });
    }
    pub fn companion(&self, from: PathBuf, candidates: Vec<PathBuf>) {
        let _ = self.tree.send(FsRequest::Companion { from, candidates });
    }
    /// Ask what branch the repository holding this folder is on. On the tree
    /// thread with the listings: it is a handful of `metadata` calls and a
    /// two-line file, and the status line is waiting for it.
    pub fn git_head(&self, dir: PathBuf) {
        let _ = self.tree.send(FsRequest::GitHead(dir));
    }
    pub fn find_project(&self, path: PathBuf, language: crate::syntax::Language) {
        let _ = self.tree.send(FsRequest::FindProject { path, language });
    }
    /// Apply a server's edits to a file that is not open.
    ///
    /// A buffer is where the user's undo lives, so a file that *is* open is
    /// edited in the editor and never here. A file nobody has open has no
    /// undo to go into and no view to follow it — and opening thirty tabs to
    /// rename a symbol is not a rename.
    pub fn splice(&self, path: PathBuf, edits: Vec<(crate::workers::lsp::Span, String)>, since: Option<SystemTime>) {
        let _ = self.io.send(FsRequest::Splice { path, edits, since });
    }
}

pub fn spawn(actions: Sender<Action>) -> FsHandle {
    spawn_with(actions, run_tree)
}

/// The same with the folders looked at as Windows has it, whatever this is.
#[cfg(test)]
pub fn spawn_checked(actions: Sender<Action>) -> FsHandle {
    spawn_with(actions, run_checked)
}

/// As a Mac follows.
#[cfg(all(test, target_os = "linux"))]
pub fn spawn_told(actions: Sender<Action>) -> FsHandle {
    spawn_with(actions, run_told)
}

fn spawn_with(actions: Sender<Action>, run_tree: Run) -> FsHandle {
    let turns = Turns::default();
    let (tree, tree_rx) = crossbeam_channel::unbounded();
    let (io, io_rx) = crossbeam_channel::unbounded();
    let trees = Lanes::new("fs-tree", doing_tree, actions.clone(), run_tree, turns.clone());
    let ios = Lanes::new("fs-io", doing_io, actions, run_io, turns);
    crate::workers::start("fs-tree", move || route_tree(tree_rx, trees, Disks::now));
    crate::workers::start("fs-io", move || route_io(io_rx, ios, Disks::now));
    FsHandle { tree, io }
}

/// How long a disk has before the status line says it is being waited for.
const SLOW: Duration = Duration::from_secs(3);

/// How many requests a lane has not finished, since when the one it is at, and
/// the row that says so for as long as there is one.
#[derive(Clone, Default)]
struct Load(Arc<Mutex<Queued>>);

type Queued = (usize, Option<Instant>, Option<Reporter>);

impl Load {
    fn add(&self, open: impl FnOnce() -> Reporter) {
        let mut load = self.0.lock().unwrap_or_else(|e| e.into_inner());
        load.0 += 1;
        load.1.get_or_insert_with(Instant::now);
        load.2.get_or_insert_with(open);
    }

    fn done(&self, requests: usize) {
        let mut load = self.0.lock().unwrap_or_else(|e| e.into_inner());
        load.0 = load.0.saturating_sub(requests);
        load.1 = (load.0 > 0).then(Instant::now);
        if load.0 == 0 {
            load.2 = None;
        }
    }

    fn failed(&self, why: String) {
        if let Some(row) = &mut self.0.lock().unwrap_or_else(|e| e.into_inner()).2 {
            row.failed(why);
        }
    }

    fn get(&self) -> (usize, Option<Instant>) {
        let load = self.0.lock().unwrap_or_else(|e| e.into_inner());
        (load.0, load.1)
    }
}

/// Requests a lane has taken, finished when this goes, on every way out.
struct Taken<'a>(&'a Load, usize);

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        self.0.done(self.1);
    }
}

type Run = fn(Receiver<FsRequest>, Sender<Action>, Load, Turn);

/// Held while a folder of a disk is open to be looked into, and while something
/// on it is renamed: Windows refuses to rename a folder with one open beneath it.
type Turn = Arc<Mutex<()>>;

/// The turn of each disk, for the lanes of both kinds.
#[derive(Clone, Default)]
struct Turns(Arc<Mutex<HashMap<PathBuf, Turn>>>);

impl Turns {
    fn of(&self, disk: &Path) -> Turn {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).entry(disk.to_path_buf()).or_default().clone()
    }

    /// Reading a link opens it. Only Windows minds, and only there is it worth
    /// waiting for a folder being listed.
    fn read_link(&self, disk: &Path, link: &Path) -> std::io::Result<PathBuf> {
        let turn = cfg!(windows).then(|| self.of(disk));
        let _turn = turn.as_ref().map(take);
        std::fs::read_link(link)
    }
}

fn take(turn: &Turn) -> MutexGuard<'_, ()> {
    turn.lock().unwrap_or_else(|e| e.into_inner())
}

type Doing = fn(&FsRequest, &Path) -> String;

fn doing_tree(request: &FsRequest, at: &Path) -> String {
    let name = |path: &Path| path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    match request {
        FsRequest::FindProject { path, .. } => format!("Finding the project of {}", name(path)),
        FsRequest::GitHead(dir) => format!("Finding the branch of {}", name(dir)),
        FsRequest::Probe { .. } | FsRequest::Names { .. } => format!("Looking for {}", at.display()),
        FsRequest::Watch { .. } | FsRequest::Rewatch | FsRequest::Check | FsRequest::Attend(_) | FsRequest::Quiet(_) => format!("Following folders at {}", at.display()),
        _ => format!("Listing folders at {}", at.display()),
    }
}

fn doing_io(_: &FsRequest, at: &Path) -> String {
    format!("Reading and saving files at {}", at.display())
}

/// The queue of each disk something was about.
struct Lanes {
    name: &'static str,
    /// What is said of a request while its disk, or what stands for one, is at it.
    doing: Doing,
    actions: Sender<Action>,
    run: Run,
    turns: Turns,
    lanes: HashMap<PathBuf, Lane>,
    /// `SLOW`, but for the tests.
    patience: Duration,
}

struct Lane {
    tx: Sender<FsRequest>,
    load: Load,
    /// Whether it has been said that it is being waited for.
    told: bool,
}

impl Lanes {
    fn new(name: &'static str, doing: Doing, actions: Sender<Action>, run: Run, turns: Turns) -> Lanes {
        Lanes { name, doing, actions, run, turns, lanes: HashMap::new(), patience: SLOW }
    }

    fn send(&mut self, disk: PathBuf, req: FsRequest) {
        let (name, run, actions) = (self.name, self.run, &self.actions);
        let work = Work::new((self.doing)(&req, &disk)).passing();
        let turns = &self.turns;
        let lane = self.lanes.entry(disk).or_insert_with_key(|disk| {
            let turn = turns.of(disk);
            let (tx, rx) = crossbeam_channel::unbounded();
            let load = Load::default();
            let (actions, taken) = (actions.clone(), load.clone());
            crate::workers::start(name, move || run(rx, actions, taken, turn));
            Lane { tx, load, told: false }
        });
        lane.load.add(|| work.start(actions));
        let _ = lane.tx.send(req);
    }

    /// To every disk there is a queue for.
    fn send_all(&mut self, req: impl Fn() -> FsRequest) {
        for disk in self.lanes.keys().cloned().collect::<Vec<_>>() {
            self.send(disk, req());
        }
    }

    /// The next request, saying meanwhile what is being waited for.
    fn next(&mut self, rx: &Receiver<FsRequest>) -> Option<FsRequest> {
        loop {
            self.say_slow();
            let waiting = self.lanes.values().any(|lane| !lane.told && lane.load.get().0 > 0);
            if !waiting {
                return rx.recv().ok();
            }
            match rx.recv_timeout(self.patience) {
                Ok(req) => return Some(req),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn say_slow(&mut self) {
        for (disk, lane) in &mut self.lanes {
            let (waiting, since) = lane.load.get();
            let is_slow = since.is_some_and(|since| since.elapsed() >= self.patience);
            if is_slow && !lane.told {
                let _ = self.actions.send(Action::Status(format!(
                    "waiting for the disk at {} ({waiting} to do there)",
                    disk.display()
                )));
            }
            // Once, until it has caught up.
            lane.told = is_slow || lane.told && waiting > 0;
        }
    }
}

/// Where the user's own files are, for what is read from there by no path.
fn user_folder() -> PathBuf {
    crate::user::dir().unwrap_or_default()
}

fn route_io(rx: Receiver<FsRequest>, mut lanes: Lanes, mounted: impl Fn() -> Disks) {
    while let Some(first) = lanes.next(&rx) {
        // Read again for each burst: a stick may have been put in.
        let (disks, turns) = (mounted(), lanes.turns.clone());
        let disk_of = |path: &Path| disks.of(path, |disk, link| turns.read_link(disk, link));
        let burst = std::iter::once(first).chain(rx.try_iter());
        let about = |req: FsRequest| {
            let mut about: Vec<PathBuf> = match &req {
                FsRequest::ReadFile { path, .. }
                | FsRequest::ReloadFile { path, .. }
                | FsRequest::CheckFile { path, .. }
                | FsRequest::MarkFile { path, .. }
                | FsRequest::ReadConfig(path)
                | FsRequest::ReadPicture(path)
                | FsRequest::DiffDisk { path, .. }
                | FsRequest::CommentAbove { path, .. }
                | FsRequest::Locate { path, .. } => vec![disk_of(path)],
                FsRequest::Declared { paths, .. } => paths.first().map(|path| disk_of(path)).into_iter().collect(),
                // Off to a thread of their own from there.
                FsRequest::Search(search) => search.roots.first().map(|root| disk_of(root)).into_iter().collect(),
                FsRequest::FindFiles { roots, .. } => roots.first().map(|root| disk_of(root)).into_iter().collect(),
                req => req.changes().into_iter().map(&disk_of).collect(),
            };
            about.sort();
            about.dedup();
            (about, req)
        };
        // All of it looked up before any is sent, so a burst about one file
        // reaches its disk as one, and is one read there.
        for (about, req) in burst.map(about).collect::<Vec<_>>() {
            match about.as_slice() {
                [] => lanes.send(disk_of(&user_folder()), req),
                [disk] => lanes.send(disk.clone(), req),
                several => {
                    let (here, arrivals) = crossbeam_channel::unbounded();
                    let bulk = Arc::new(Bulk::spawn(lanes.actions.clone(), several.iter().map(|disk| lanes.turns.of(disk)).collect(), Some((arrivals, several.len()))));
                    bulk.send(req);
                    for disk in several {
                        lanes.send(disk.clone(), FsRequest::Crossing(bulk.clone(), here.clone()));
                    }
                }
            }
        }
    }
}

fn route_tree(rx: Receiver<FsRequest>, mut lanes: Lanes, mounted: impl Fn() -> Disks) {
    // Not a disk: the names under the pointer are looked for on several.
    let pointer = PathBuf::from("the link under the pointer");
    // Apart from it: these are asked by nobody, and one on a disk that does not
    // answer must not hold up the one that was.
    let on_screen = PathBuf::from("the files named on screen");
    // The disks each scope has folders watched on, told when it has none left.
    let mut watched: HashMap<WatchScope, HashMap<PathBuf, Wanted>> = HashMap::new();
    let mut is_away = false;
    let mut running = 0usize;
    while let Some(first) = lanes.next(&rx) {
        let (disks, turns) = (mounted(), lanes.turns.clone());
        let disk_of = |path: &Path| disks.of(path, |disk, link| turns.read_link(disk, link));
        for req in std::iter::once(first).chain(rx.try_iter()) {
            match req {
                FsRequest::Watch { scope, dirs, files } => {
                    let mut by_disk: HashMap<PathBuf, Wanted> =
                        watched.get(&scope).into_iter().flat_map(|disks| disks.keys()).map(|disk| (disk.clone(), Default::default())).collect();
                    // A file with its folder, wherever it links to itself.
                    let of_dir: BTreeMap<PathBuf, PathBuf> =
                        dirs.into_iter().map(|dir| (dir.clone(), disk_of(&dir))).collect();
                    for file in files {
                        let folder = file.parent().unwrap_or(&file);
                        let disk = of_dir.get(folder).cloned().unwrap_or_else(|| disk_of(folder));
                        by_disk.entry(disk).or_default().1.push(file);
                    }
                    for (dir, disk) in of_dir {
                        by_disk.entry(disk).or_default().0.push(dir);
                    }
                    let known: HashSet<PathBuf> = watched.values().flat_map(|disks| disks.keys()).cloned().collect();
                    let still = by_disk.iter().filter(|(_, (dirs, _))| !dirs.is_empty()).map(|(disk, wanted)| (disk.clone(), wanted.clone()));
                    let before = watched.insert(scope, still.collect()).unwrap_or_default();
                    for (disk, (dirs, files)) in by_disk {
                        // A disk is looked at again when what is wanted of it is not the same.
                        if before.get(&disk).is_some_and(|before| *before == (dirs.clone(), files.clone())) {
                            continue;
                        }
                        if disks.is_remote(&disk) && !known.contains(&disk) {
                            lanes.send(disk.clone(), FsRequest::Check);
                        }
                        // Said again to each: it may be the first thing asked of that disk.
                        if is_away {
                            lanes.send(disk.clone(), FsRequest::Attend(false));
                        }
                        if running > 0 {
                            lanes.send(disk.clone(), FsRequest::Quiet(Some(crossbeam_channel::bounded(0).0)));
                        }
                        lanes.send(disk, FsRequest::Watch { scope, dirs, files });
                    }
                }
                FsRequest::Rewatch => {
                    for disk in watched.values().flat_map(|disks| disks.keys()).cloned().collect::<HashSet<_>>() {
                        lanes.send(disk, FsRequest::Rewatch);
                    }
                }
                FsRequest::Attend(here) => {
                    is_away = !here;
                    for disk in watched.values().flat_map(|disks| disks.keys()).cloned().collect::<HashSet<_>>() {
                        lanes.send(disk, FsRequest::Attend(here));
                    }
                }
                FsRequest::Quiet(Some(told)) => {
                    running += 1;
                    lanes.send_all(|| FsRequest::Quiet(Some(told.clone())));
                }
                FsRequest::Quiet(None) => {
                    running -= 1;
                    if running == 0 {
                        lanes.send_all(|| FsRequest::Quiet(None));
                    }
                }
                FsRequest::ListDir(path, order) => lanes.send(disk_of(&path), FsRequest::ListDir(path, order)),
                FsRequest::FoldersIn(root) => lanes.send(disk_of(&root), FsRequest::FoldersIn(root)),
                FsRequest::GitHead(dir) => lanes.send(disk_of(&dir), FsRequest::GitHead(dir)),
                FsRequest::FindProject { path, language } => lanes.send(disk_of(&path), FsRequest::FindProject { path, language }),
                req @ FsRequest::Probe { .. } => lanes.send(pointer.clone(), req),
                req @ FsRequest::Names { .. } => lanes.send(on_screen.clone(), req),
                // Each may look on every disk with a folder open, and a key was
                // pressed for it: none of them waits for another.
                FsRequest::Resolve { specs, bases, extensions } => {
                    let actions = lanes.actions.clone();
                    crate::workers::start("fs", move || { let _task = Work::new("Looking for the file under the cursor").start(&actions);
                        let _ = actions.send(resolved(specs, &bases, &extensions));
                    });
                }
                FsRequest::Companion { from, candidates } => {
                    let actions = lanes.actions.clone();
                    crate::workers::start("fs", move || { let _task = Work::new("Looking for the companion file").start(&actions);
                        let found = candidates.into_iter().find(|path| path.is_file());
                        let _ = actions.send(Action::CompanionFound { from, found });
                    });
                }
                _ => {}
            }
        }
    }
}

/// Whether a read failed for there being no file: nothing has the name, or a
/// folder does, which each system refuses in its own words.
fn is_no_file(path: &Path, why: &std::io::Error) -> bool {
    why.kind() == std::io::ErrorKind::NotFound || path.is_dir()
}

/// What `path` is called once these are done. A watch is on a folder and goes
/// on calling it what it was: until it is put on again, what is said to happen
/// in a folder that was renamed happened in the one it is now.
fn after(path: &Path, moves: &[(&Path, &Path)]) -> PathBuf {
    moves.iter().fold(path.to_path_buf(), |path, (from, to)| match path.strip_prefix(from) {
        Ok(rest) if rest != Path::new("") => to.join(rest),
        _ => path,
    })
}

/// Whether two names are one file's for differing only in their capitals.
fn is_recased(from: &Path, to: &Path) -> bool {
    let folded = |path: &Path| composed(&path.to_string_lossy()).to_lowercase();
    from != to && folded(from) == folded(to) && crate::disk::real(from).ok() == crate::disk::real(to).ok()
}

/// Whether a watcher event means the file or directory actually changed.
/// inotify reports plain *reads* too (`Access(Open)` fires when we open a file
/// to read it), and taking those as changes is a loop: reloading an open file
/// reads it, the read is reported, the report reloads it again, forever. Only
/// `Access(Close(Write))` is a real change — it is how some platforms announce
/// a finished write.
///
/// What it was, for the first path it names and for the last: only a rename
/// that knows both its ends has two.
fn touches(kind: &EventKind) -> Option<(Touch, Touch)> {
    let one = |touch| Some((touch, touch));
    match kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => one(Touch::Changed),
        EventKind::Access(_) => None,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(RenameMode::To)) => one(Touch::Created),
        EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(RenameMode::From)) => one(Touch::Deleted),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)) => Some((Touch::Deleted, Touch::Created)),
        _ => one(Touch::Changed),
    }
}

/// Two things that happened to one path, as the one they come to.
pub(super) fn both(first: Touch, then: Touch) -> Touch {
    match (first, then) {
        (Touch::Deleted, Touch::Created) => Touch::Changed,
        (Touch::Created, Touch::Changed) => Touch::Created,
        (_, then) => then,
    }
}

impl FsRequest {
    /// The path this request is *following* — a re-read of a file that is open,
    /// whether it answers with the text or with a question about it. `None` for
    /// everything else, and everything else is never dropped.
    ///
    /// Two of these about one path are one question asked twice, and only the
    /// last one is about the file as it is now.
    /// The paths this makes, writes, moves or takes away.
    fn changes(&self) -> Vec<&Path> {
        match self {
            FsRequest::Create { path, .. }
            | FsRequest::Make { path, .. }
            | FsRequest::WriteFile { path, .. }
            | FsRequest::TakeBack(Stray { path, .. })
            | FsRequest::Splice { path, .. } => vec![path],
            FsRequest::Rename { from, to, .. } | FsRequest::Copy { from, to } => vec![from, to],
            FsRequest::Remove { paths, .. } => paths.iter().map(PathBuf::as_path).collect(),
            _ => Vec::new(),
        }
    }

    fn follows(&self) -> Option<&Path> {
        match self {
            FsRequest::ReloadFile { path, .. } | FsRequest::CheckFile { path, .. } => Some(path),
            _ => None,
        }
    }
}

/// Linux says which name became which by itself, and on a Mac the checker finds out.
type FsDebouncer = Debouncer<RecommendedWatcher, NoCache>;

/// What is worth waking the editor for, as one set the watcher thread can ask.
///
/// The watcher hears about everything in every directory it is watching, and
/// most of it is nobody's business: a build writing beside an open file, git
/// rewriting its index, a formatter passing over a folder the sidebar is not
/// showing. Deciding here — where the event already is — is the difference
/// between the UI thread looking a path up and throwing it away, and never
/// hearing about it at all.
#[derive(Default)]
struct Interest {
    /// Folders whose every child counts: what the sidebar is showing.
    whole: HashSet<PathBuf>,
    /// Folders of which only what marks a project does.
    marks: HashSet<PathBuf>,
    /// And the individual files, for the folders watched for their sake.
    files: HashSet<PathBuf>,
    /// Every folder watched, whole or not.
    watched: HashSet<PathBuf>,
    /// All of those and the files, and the folders above them: what comes or
    /// goes there takes them along.
    above: HashSet<PathBuf>,
    /// Which file each of `files` is. One made and renamed in a moment is only
    /// heard of as made, under its last name.
    known: HashMap<PathBuf, Id>,
}

/// What is heard of in a folder that is followed for the projects in it: what
/// marks one, and how its files are written.
pub(super) fn says_of_a_project(name: &std::ffi::OsStr) -> bool {
    name == crate::user::editor_config::NAME || name.to_str().is_some_and(super::project::is_mark)
}

impl Interest {
    /// Which files these are, with what is `known` already.
    fn knowing(mut self, known: &HashMap<PathBuf, Id>) -> Interest {
        let id_of = |path: &PathBuf| known.get(path).copied().or_else(|| crate::workers::check::id_of(path));
        self.known = self.files.iter().filter_map(|path| Some((path.clone(), id_of(path)?))).collect();
        self
    }

    /// The files followed that went, and are what was just made by another name.
    /// Asks the disk of no more than what is followed until one of them went.
    fn renamed_unheard(&self, made: &[&Path], heard: &[(&Path, &Path)]) -> Vec<(PathBuf, PathBuf)> {
        if made.is_empty() {
            return Vec::new();
        }
        let is_gone = |path: &Path| !heard.iter().any(|(from, _)| *from == path) && !path.exists();
        let gone: HashMap<Id, &PathBuf> = self.known.iter().filter(|(path, _)| is_gone(path)).map(|(path, id)| (*id, path)).collect();
        if gone.is_empty() {
            return Vec::new();
        }
        made.iter().filter_map(|to| Some(((*gone.get(&crate::workers::check::id_of(to)?)?).clone(), to.to_path_buf()))).collect()
    }

    fn wants(&self, path: &Path) -> bool {
        // A folder the tree shows: anything appearing in it, going from it or
        // renamed inside it is a row that has to change, open or not.
        path.parent().is_some_and(|dir| self.whole.contains(dir))
            // A file something here is holding, or a folder: it can be deleted
            // or replaced under us, and so can the one it is in.
            || self.above.contains(path)
            || path.parent().is_some_and(|dir| self.marks.contains(dir)) && path.file_name().is_some_and(says_of_a_project)
    }

    /// Either end is reason enough: a file moved *out* of a folder the tree
    /// shows is a row that has to go, and one moved *in* is a row that has to
    /// appear. A buffer at either name has to follow it, or its next save
    /// writes the file back into existence where it used to be.
    fn wants_move(&self, from: &Path, to: &Path) -> bool {
        self.wants(from) || self.wants(to)
    }

    /// The watched folders these events took away or put there, themselves or
    /// with a folder above them. A watch is on the folder and not on its name.
    fn replaced(&self, events: &[DebouncedEvent]) -> Vec<PathBuf> {
        let named: HashSet<&Path> = events
            .iter()
            .filter(|event| matches!(touches(&event.event.kind), Some((Touch::Created | Touch::Deleted, _))))
            .flat_map(|event| event.event.paths.iter().map(PathBuf::as_path))
            .collect();
        if named.is_empty() {
            return Vec::new();
        }
        self.watched.iter().filter(|dir| dir.ancestors().any(|above| named.contains(above))).cloned().collect()
    }
}

/// The application's watch set: what each scope asked for, and what is
/// actually installed. Nothing here is proportional to the tree — only to the
/// handful of directories the scopes named.
#[derive(Default)]
struct Watches {
    wanted: HashMap<WatchScope, Wanted>,
    /// Watching the same directory twice would deliver every event twice, so
    /// the union is installed once no matter how many scopes want it.
    installed: HashSet<PathBuf>,
    /// The folders the system gives no watch on, until they may be others.
    refused: HashSet<PathBuf>,
    /// By the folder an open file is in, those above it that say what it is part of.
    projects: HashMap<PathBuf, Vec<PathBuf>>,
}

impl Watches {
    fn declare(&mut self, scope: WatchScope, dirs: Vec<PathBuf>, files: Vec<PathBuf>) {
        if scope == WatchScope::Docs {
            // For as long as the files are open.
            self.projects.retain(|folder, _| dirs.contains(folder));
        }
        self.wanted.insert(scope, (dirs, files));
    }

    /// Follow those above a folder with an open file in it: as they were just
    /// looked up, or once. Answers whether they are others than before.
    fn follow_above(&mut self, folder: &Path, inside: Option<&[PathBuf]>) -> bool {
        if inside.is_none() && self.projects.contains_key(folder) {
            return false;
        }
        let followed = match inside {
            Some(inside) => super::project::followed(inside),
            None => super::project::followed(&super::project::inside(folder)),
        };
        if self.projects.get(folder) == Some(&followed) {
            return false;
        }
        self.projects.insert(folder.to_path_buf(), followed);
        true
    }

    /// Every folder wanted, for whatever it is.
    fn folders(&self) -> HashSet<&PathBuf> {
        self.wanted.values().flat_map(|(dirs, _)| dirs).chain(self.projects.values().flatten()).collect()
    }

    /// The repositories open files are in, for the one file in each that names
    /// the branch.
    fn declare_repos(&mut self, docs: &[PathBuf]) {
        let mut repos: Vec<PathBuf> = docs.iter().filter_map(|dir| head_dir(dir)).collect();
        repos.sort();
        repos.dedup();
        let (dirs, heads) = repos
            .into_iter()
            .map(|dir| {
                let tables = dir.join(REFTABLE);
                match tables.is_dir() {
                    true => (tables.clone(), tables.join(TABLES)),
                    false => (dir.clone(), dir.join("HEAD")),
                }
            })
            .unzip();
        self.declare(WatchScope::Repos, dirs, heads);
    }

    /// What the watcher thread should let through, rebuilt whenever a scope
    /// changes its mind. Bounded by what the scopes named, and read under a
    /// lock no UI thread ever takes.
    fn interest(&self) -> Interest {
        let mut interest = Interest::default();
        for (scope, (dirs, files)) in &self.wanted {
            if scope.whole() {
                interest.whole.extend(dirs.iter().cloned());
            }
            interest.files.extend(files.iter().cloned());
        }
        interest.marks = self.projects.values().flatten().cloned().collect();
        interest.watched = self.folders().into_iter().cloned().collect();
        interest.above = interest.watched.iter().chain(&interest.files).flat_map(|path| path.ancestors()).map(Path::to_path_buf).collect();
        interest
    }

    /// What to drop and what to add: the watches nobody wants any more, and
    /// the wanted ones not installed yet. A directory two scopes want survives
    /// either of them dropping it — that is the whole point of the union.
    fn diff(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let union = self.folders();
        let drop = self
            .installed
            .iter()
            .filter(|path| !union.contains(*path))
            .cloned()
            .collect();
        let mut add: Vec<PathBuf> = union
            .into_iter()
            .filter(|path| !self.installed.contains(*path) && !self.refused.contains(*path))
            .cloned()
            .collect();
        // A folder before those in it, whose coming it then tells of.
        add.sort();
        (drop, add)
    }

    /// Install the difference. The live watches `rearm` says are dropped first,
    /// for when the paths are the same but the inodes behind them may not be.
    /// `false` when the system has no more watches to give.
    fn apply(&mut self, d: &mut FsDebouncer, rearm: impl Fn(&Path) -> bool) -> bool {
        for path in self.installed.extract_if(|path| rearm(path)) {
            // An error is a watch that went with its folder.
            let _ = d.unwatch(&path);
        }
        let wanted: HashSet<PathBuf> = self.folders().into_iter().cloned().collect();
        self.refused.retain(|path| !rearm(path) && wanted.contains(path));
        let (drop, add) = self.diff();
        for path in drop {
            let _ = d.unwatch(&path);
            self.installed.remove(&path);
        }
        for path in add {
            // One watch per directory, non-recursive, installed in O(1).
            match d.watch(&path, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.installed.insert(path);
                }
                Err(error) if matches!(error.kind, notify::ErrorKind::MaxFilesWatch) => return false,
                // Gone, or not to be read: it is asked for again when it is back.
                Err(why) => {
                    if path.exists() {
                        complain!("{} is not watched: {why}", path.display());
                        self.refused.insert(path);
                    }
                }
            }
        }
        true
    }
}

/// The watcher of one disk's folders, telling of what `interest` wants: written
/// by the disk's thread when a scope changes what it wants, read by the
/// watcher's own on every batch. The UI thread neither touches it nor waits.
/// `replaced` is told of the watched folders that may be others by now, and
/// `tell` where to look, if somebody does.
fn watcher(watch_actions: Sender<Action>, wanted: Arc<Mutex<Interest>>, replaced: Sender<PathBuf>, tell: Option<Sender<HashSet<PathBuf>>>) -> Option<FsDebouncer> {
    new_debouncer_opt(
        // Short enough that a file dropped in by a file manager shows up while
        // the user is still looking at the window, long enough that unpacking
        // an archive is a few listings rather than one per file.
        notify_debouncer_full::Config::default().with_timeout(super::check::SETTLES),
        move |res: DebounceEventResult| {
            // The watcher lost track. The kernel's queue overflowed, or a
            // backend went away and came back: events happened that will never
            // be delivered, and everything derived from them is now a guess.
            // Notify says so with a flag rather than with a path, and an error
            // says the same thing more loudly — either way what is on screen
            // has to be asked again, because nothing else will ever mention it.
            let lost = match &res {
                Ok(events) => events.iter().any(|e| e.need_rescan()),
                Err(_) => true,
            };
            if lost {
                crate::logfile::note("what changed on the disk was lost track of: all of it is looked at again");
                let _ = watch_actions.send(Action::FsLostTrack);
            }
            if let Ok(events) = res {
                // Before anything is said of them: the listing that is asked
                // for in answer is what has the watches put back.
                for dir in wanted.lock().unwrap_or_else(|e| e.into_inner()).replaced(&events) {
                    let _ = replaced.send(dir);
                }
                if let Some(tell) = &tell {
                    let wanted = wanted.lock().unwrap_or_else(|e| e.into_inner());
                    let names = events.iter().flat_map(|event| &event.event.paths);
                    let names: HashSet<PathBuf> = names.filter(|path| wanted.wants(path) || wanted.watched.iter().any(|dir| dir.starts_with(path))).cloned().collect();
                    if !names.is_empty() {
                        let _ = tell.send(names);
                    }
                    return;
                }
                // A rename another program performed, when the platform is
                // kind enough to report both halves of it as one event. That
                // is a *move*, not a delete and a create, and the difference
                // matters: the buffer that was at the old name is still that
                // buffer and has to follow, or its next save writes the file
                // back into existence where it used to be.
                let mut moves: Vec<(&Path, &Path)> = Vec::new();
                // What each event calls its paths, and what they are called now.
                let mut named: Vec<(&DebouncedEvent, Vec<PathBuf>)> = Vec::new();
                for event in &events {
                    let now: Vec<PathBuf> = event.event.paths.iter().map(|path| after(path, &moves)).collect();
                    if let EventKind::Modify(ModifyKind::Name(RenameMode::Both)) = event.event.kind
                        && let ([from, to], [from_now, to_now]) = (&event.event.paths[..], &now[..])
                    {
                        let wanted = wanted.lock().unwrap_or_else(|e| e.into_inner()).wants_move(from, to);
                        // Somebody put the old text aside and wrote the file
                        // again, as Emacs does: the file is still where it was.
                        // Or the same one, on a disk where capitals are all one.
                        if wanted && (!from_now.exists() || is_recased(from_now, to_now)) {
                            let _ = watch_actions.send(Action::PathMoved { from: from_now.clone(), to: to_now.clone() });
                        }
                        moves.push((from, to));
                    }
                    named.push((event, now));
                }
                let mut wanted = wanted.lock().unwrap_or_else(|e| e.into_inner());
                let made: Vec<&Path> = events
                    .iter()
                    .filter(|event| matches!(touches(&event.event.kind), Some((Touch::Created, _))))
                    .flat_map(|event| event.event.paths.iter().map(PathBuf::as_path))
                    .collect();
                for (from, to) in wanted.renamed_unheard(&made, &moves) {
                    let _ = watch_actions.send(Action::PathMoved { from, to });
                }
                let mut touched: BTreeMap<PathBuf, Touch> = BTreeMap::new();
                for (event, now_named) in &named {
                    let Some(touches) = touches(&event.event.kind) else { continue };
                    let last = event.event.paths.len().saturating_sub(1);
                    for (n, (path, now_named)) in event.event.paths.iter().zip(now_named).enumerate() {
                        // Everything else in the folders we watch belongs to
                        // somebody else. This is where it stops.
                        if !wanted.wants(path) {
                            continue;
                        }
                        let now = if n == last { touches.1 } else { touches.0 };
                        let first = touched.get(now_named).copied();
                        touched.insert(now_named.clone(), first.map_or(now, |first| both(first, now)));
                    }
                }
                // One written again whole is another file by the same name.
                for path in touched.keys().filter(|path| wanted.files.contains(*path)).cloned().collect::<Vec<_>>() {
                    if let Some(id) = crate::workers::check::id_of(&path) {
                        wanted.known.insert(path, id);
                    }
                }
                if !touched.is_empty() {
                    let _ = watch_actions.send(Action::FsChanged(touched.into_iter().collect()));
                }
            }
        },
        NoCache,
    )
    .ok()
}

/// Listings and watches: the cheap half, kept on a thread of its own so the
/// answer to "what is in this folder" is never behind a slow read or write.
fn run_tree(rx: Receiver<FsRequest>, actions: Sender<Action>, load: Load, turn: Turn) {
    let checker = match () {
        _ if cfg!(windows) => Some(Checker::default()),
        _ if cfg!(target_os = "macos") => Some(Checker::told()),
        _ => None,
    };
    follow(checker, rx, actions, load, turn);
}

#[cfg(all(test, target_os = "linux"))]
fn run_told(rx: Receiver<FsRequest>, actions: Sender<Action>, load: Load, turn: Turn) {
    follow(Some(Checker::told()), rx, actions, load, turn);
}

#[cfg(test)]
fn run_checked(rx: Receiver<FsRequest>, actions: Sender<Action>, load: Load, turn: Turn) {
    follow(Some(Checker::default()), rx, actions, load, turn);
}

/// Look at one more of the things wanted, and say what a round over them came
/// to. `row` is there for as long as the round is.
fn check(checker: &mut Checker, wanted: &Interest, row: &mut Option<Reporter>, looks: &Sender<Receiver<()>>, actions: &Sender<Action>, turn: &Turn) {
    let row_now = row.get_or_insert_with(|| Work::new("Looking for changes on disk").passing().once_slow(actions));
    row_now.advance(1, String::new);
    let changes = {
        let _turn = take(turn);
        let (_until_done, is_done) = crossbeam_channel::bounded(0);
        let _ = looks.send(is_done);
        checker.step()
    };
    if !checker.is_going()
        && let Some(row) = row.take()
    {
        // Every second or so, for as long as the editor is open: not history.
        row.withdraw();
    }
    let Some(changes) = changes else { return };
    let is_unwanted = |path: &Path| path.parent().is_some_and(|dir| wanted.marks.contains(dir)) && !wanted.wants(path);
    for (from, to) in changes.moved {
        if wanted.wants_move(&from, &to) {
            let _ = actions.send(Action::PathMoved { from, to });
        }
    }
    // The folders in one are looked at too, for what may have moved with them.
    let touched: Vec<(PathBuf, Touch)> = changes.touched.into_iter().filter(|(path, _)| !is_unwanted(path)).collect();
    if !touched.is_empty() {
        let _ = actions.send(Action::FsChanged(touched));
    }
}

/// Lists each look that a disk keeps waiting. The thread that looks cannot say
/// so: it is the one that waits.
fn list_waits(looks: Receiver<Receiver<()>>, actions: &Sender<Action>) {
    for is_done in looks {
        if is_done.recv_timeout(crate::state::progress::DELAY) == Err(crossbeam_channel::RecvTimeoutError::Timeout) {
            let _row = Work::new("Waiting for a disk to answer").passing().start(actions);
            let _ = is_done.recv();
        }
    }
}

/// Tell the watcher what is wanted now. A checker knows by itself which file is
/// which. The disk is asked while nobody waits for the lock.
fn declare(interest: &Mutex<Interest>, watches: &Watches, is_watched: bool) {
    let mut wanted = watches.interest();
    if is_watched {
        let known = interest.lock().unwrap_or_else(|e| e.into_inner()).known.clone();
        wanted = wanted.knowing(&known);
    }
    *interest.lock().unwrap_or_else(|e| e.into_inner()) = wanted;
}

/// With a `checker` that is not told where, nothing is watched: it looks, between
/// one request and the next. So it is on Windows, on a disk other machines write
/// on, which no system tells of, and where there are no watches left to take. On this thread, so that a folder has been looked at by the time the
/// listing asked for after it is read.
fn follow(mut checker: Option<Checker>, rx: Receiver<FsRequest>, actions: Sender<Action>, load: Load, turn: Turn) {
    let mut row: Option<Reporter> = None;
    let mut looks: Option<Sender<Receiver<()>>> = None;
    let interest: Arc<Mutex<Interest>> = Default::default();
    // Made for the first folder watched, and held for the life of the thread.
    let mut debouncer: Option<FsDebouncer> = None;
    let mut watches = Watches::default();
    let (replaced, came_back) = crossbeam_channel::unbounded();
    let (tell, told) = crossbeam_channel::unbounded();

    loop {
        let due = checker.as_ref().and_then(Checker::due).map_or_else(crossbeam_channel::never, crossbeam_channel::at);
        let mut others: HashSet<PathBuf> = HashSet::new();
        let first = crossbeam_channel::select_biased! {
            recv(rx) -> first => match first {
                Ok(first) => Some(first),
                Err(_) => return,
            },
            recv(came_back) -> dir => {
                others.extend(dir);
                None
            }
            recv(told) -> names => {
                if let (Some(checker), Ok(names)) = (&mut checker, names) {
                    checker.tell(names);
                }
                continue;
            }
            recv(due) -> _ => {
                if let Some(checker) = &mut checker {
                    let wanted = interest.lock().unwrap_or_else(|e| e.into_inner());
                    let looks = looks.get_or_insert_with(|| {
                        let (looks, begun) = crossbeam_channel::unbounded();
                        let actions = actions.clone();
                        crate::workers::start("fs", move || list_waits(begun, &actions));
                        looks
                    });
                    check(checker, &wanted, &mut row, looks, &actions, &turn);
                }
                continue;
            }
        };
        // Fold in everything already queued: a burst that names the same
        // directory ten times is one listing, and a scope that redeclared
        // itself twice is one diff. Coalesce, don't queue.
        let mut listings: Vec<(PathBuf, crate::state::filetree::Order)> = Vec::new();
        let mut projects: Vec<(PathBuf, crate::syntax::Language, Vec<PathBuf>)> = Vec::new();
        let mut within: Option<PathBuf> = None;
        // Dropped, which is the answer, once this burst is through.
        let mut quieted: Vec<Sender<()>> = Vec::new();
        let mut rearm = false;
        let mut is_declared = false;
        let mut probe: Option<FsRequest> = None;
        let mut heads: Vec<PathBuf> = Vec::new();
        let batch: Vec<FsRequest> = first.into_iter().chain(rx.try_iter()).collect();
        let _taken = Taken(&load, batch.len());
        for req in batch {
            match req {
                FsRequest::ListDir(path, order) => match listings.iter_mut().find(|(asked, _)| *asked == path) {
                    Some((_, wanted)) => *wanted = order,
                    None => listings.push((path, order)),
                },
                FsRequest::FoldersIn(root) => within = Some(root),
                FsRequest::Watch { scope, dirs, files } => {
                    if scope == WatchScope::Docs {
                        let _turn = take(&turn);
                        watches.declare_repos(&dirs);
                        for folder in &dirs {
                            watches.follow_above(folder, None);
                        }
                    }
                    watches.declare(scope, dirs, files);
                    is_declared = true;
                }
                FsRequest::Check => {
                    checker.get_or_insert_default().look_by_itself();
                }
                FsRequest::Rewatch => rearm = true,
                FsRequest::Attend(here) => {
                    if let Some(checker) = &mut checker {
                        checker.attend(here);
                    }
                }
                FsRequest::Quiet(told) => {
                    if let Some(checker) = &mut checker {
                        if told.is_some() { checker.pause() } else { checker.resume() }
                    }
                    quieted.extend(told);
                }
                // Coalesced down to one, which the pointer's own is: the
                // questions behind it are about words it has already left.
                req @ FsRequest::Probe { .. } => probe = Some(req),
                // Coalesced by folder: opening twenty files out of one
                // directory asks about that directory once.
                FsRequest::GitHead(dir)
                    if !heads.contains(&dir) => {
                        heads.push(dir);
                    }
                FsRequest::Names { view, from, names, bases, extensions } => {
                    let found = names
                        .into_iter()
                        .map(|(name, spec)| (name, !spec.is_share() && find(&spec, &bases, &extensions).is_some()))
                        .collect();
                    let _ = actions.send(Action::NamesFound { view, from, found });
                }
                FsRequest::FindProject { path, language } => {
                    let _turn = take(&turn);
                    let folder = path.parent().unwrap_or(&path);
                    let inside = super::project::inside(folder);
                    is_declared |= watches.follow_above(folder, Some(&inside));
                    projects.push((path, language, inside));
                }
                _ => {}
            }
        }
        if let Some(FsRequest::Probe {
            spec,
            bases,
            extensions,
            view,
            start,
            end,
            version,
        }) = probe
        {
            let _ = actions.send(Action::LinkProbed {
                view,
                start,
                end,
                version,
                found: find(&spec, &bases, &extensions).is_some(),
            });
        }
        // Asked when a file is opened or saved, which is when a repository made
        // since around the open ones is noticed.
        if !heads.is_empty()
            && let Some((dirs, _)) = watches.wanted.get(&WatchScope::Docs).cloned()
        {
            {
                let _turn = take(&turn);
                watches.declare_repos(&dirs);
            }
            is_declared = true;
        }
        if is_declared {
            declare(&interest, &watches, checker.is_none());
        }
        // One listed again may be read by now.
        for (path, _) in &listings {
            watches.refused.remove(path);
        }
        // Watches first: arming before reading means a file that appears
        // between the two is reported rather than missed.
        let is_told = checker.as_ref().is_some_and(Checker::is_told);
        let mut look = rearm;
        if checker.is_none() || is_told {
            let (dropped, added) = watches.diff();
            let is_wanted = debouncer.is_some() || !added.is_empty();
            if debouncer.is_none() && is_wanted {
                debouncer = watcher(actions.clone(), interest.clone(), replaced.clone(), is_told.then(|| tell.clone()));
            }
            others.extend(came_back.try_iter());
            // For any of these a Mac begins all of its watching again, and does
            // not say of a watched folder that it went in between.
            look |= !(dropped.is_empty() && added.is_empty() && others.is_empty());
            let is_watched = debouncer.as_mut().is_some_and(|d| watches.apply(d, |dir| rearm || others.contains(dir)));
            // Every watch the system allows is taken, by whichever programs.
            if is_wanted && !is_watched {
                crate::logfile::note("the system has no more watches to give: folders are looked at every so often");
                checker.get_or_insert_default().look_by_itself();
            }
            // What was done in one before it was followed again, nobody told of.
            let again: Vec<(PathBuf, Touch)> = others
                .iter()
                .filter(|dir| watches.installed.contains(*dir) && !dir.ancestors().skip(1).any(|above| others.contains(above) && watches.installed.contains(above)))
                .map(|dir| (dir.clone(), Touch::Created))
                .collect();
            if checker.is_none() && !again.is_empty() {
                let _ = actions.send(Action::FsChanged(again));
            }
        }
        if let Some(checker) = &mut checker {
            if !checker.is_told() {
                debouncer = None;
            }
            let wanted = interest.lock().unwrap_or_else(|e| e.into_inner());
            let _turn = take(&turn);
            for (path, _) in &listings {
                checker.catch_up(path);
            }
            for dir in projects.iter().flat_map(|(_, _, inside)| inside).collect::<HashSet<_>>() {
                checker.catch_up(dir);
            }
            checker.want(&wanted.whole, &wanted.marks, &wanted.files);
            if look {
                checker.hurry();
            }
        }
        for dir in heads {
            let branch = {
                let _turn = take(&turn);
                git_branch(&dir)
            };
            let _ = actions.send(Action::GitBranch { dir, branch });
        }
        for (path, order) in listings {
            let listing = {
                let _turn = take(&turn);
                list_dir(&path, order)
            };
            let _ = actions.send(Action::DirListed { path, listing });
        }
        // Files of one language in the same folders are in one project.
        let mut found: HashMap<(Vec<PathBuf>, crate::syntax::Language), _> = HashMap::new();
        for (path, language, inside) in projects {
            let (root, set_up) = found
                .entry((inside, language))
                .or_insert_with_key(|(inside, language)| {
                    let _turn = take(&turn);
                    (super::project::of(inside, *language), super::project::set_up_for(inside, *language))
                })
                .clone();
            let _ = actions.send(Action::ProjectFound { path, language, root, set_up });
        }
        if let Some(root) = within {
            let (folders, files): (Vec<PathBuf>, Vec<PathBuf>) = {
                let _turn = take(&turn);
                crate::user::everything_in(&root).into_iter().partition(|path| path.is_dir())
            };
            let files: Vec<PathBuf> = files.into_iter().filter(|path| crate::user::user_file(path).is_some()).collect();
            let real = |path: &PathBuf| crate::disk::real(path).ok().filter(|real| real != path);
            let links = files.iter().filter_map(|path| Some((real(path)?, path.clone()))).collect();
            let _ = actions.send(Action::UserFoldersFound { folders, files, links });
        }
    }
}

/// Everything that can take a while: reads, writes, and the file operations.
///
/// Requests wait in a queue rather than being taken one at a time, because one
/// kind of them can be dropped: a re-read of a file that is named again further
/// along answers about a version nobody will want. Everything else keeps its
/// place and its turn — a write, a rename, a delete is something the user asked
/// for once, and two of them are two things that have to happen.
fn run_io(rx: Receiver<FsRequest>, actions: Sender<Action>, load: Load, turn: Turn) {
    let bulk = Arc::new(Bulk::spawn(actions.clone(), vec![turn.clone()], None));
    // Those at work on something of this disk and another.
    let mut crossings: Vec<Arc<Bulk>> = Vec::new();
    let mut queue: VecDeque<FsRequest> = VecDeque::new();
    while let Ok(first) = rx.recv() {
        queue.push_back(first);
        queue.extend(rx.try_iter());
        while let Some(req) = queue.pop_front() {
            let _taken = Taken(&load, 1);
            // Coalesce, don't queue. A burst about one file — an archive
            // unpacking over it, a build writing it every second — is one read
            // of what it says now, not one read per event each answering about
            // a version that was already gone before it started.
            // Not one a person asked for: a question from the watcher behind it
            // answers less than they wanted, and would lose them the rest.
            let asked = matches!(&req, FsRequest::ReloadFile { asked: true, .. });
            if !asked && req.follows().is_some_and(|path| {
                queue.iter().any(|other| other.follows() == Some(path))
            }) {
                continue;
            }
            // Anything about a path a slow thread still has work on waits for
            // it there: "delete this, then make it again" is in that order.
            crossings.retain(|crossing| !crossing.is_idle());
            if let Some(busy) = crossings.iter().rev().chain([&bulk]).find(|busy| busy.is_about(&req)) {
                busy.send(req);
                continue;
            }
            match req {
                FsRequest::ReadConfig(path) => {
                    let config = crate::user::editor_config::EditorConfig::of(&path);
                    let _ = actions.send(Action::ConfigRead { path, config });
                }
                FsRequest::ReadPicture(path) => {
                    if let Ok(picture) = super::pictures::read(&path) {
                        let _ = actions.send(Action::PictureRead { path, picture: Box::new(picture) });
                    }
                }
                FsRequest::ReadFile { path, binary: false, wanted: None, .. } if super::pictures::may_be_one(&path) && is_binary(&path) => {
                    let _ = actions.send(match super::pictures::read(&path) {
                        Ok(picture) => Action::PictureRead { path, picture: Box::new(picture) },
                        Err(_) => Action::FileIsBinary { path },
                    });
                }
                FsRequest::ReadFile { path, binary, wanted, config: is_followed } => {
                    // What was guessed of it before says nothing of what it is now.
                    let converted = wanted.is_some_and(|wanted| !wanted.is_chosen) && holds_utf8(&path);
                    let encoding = wanted.filter(|_| !converted).map(|wanted| wanted.encoding);
                    if converted {
                        let _ = actions.send(Action::EncodingFound { path: path.clone(), encoding: None });
                    }
                    match read_file(&path, binary, encoding) {
                    Ok(Some(mut file)) => {
                        let config = crate::user::editor_config::EditorConfig::of(&path);
                        if let Some(charset) = config.charset.filter(|_| is_followed && encoding.is_none()) {
                            file = read_as_said(&path, file, charset);
                        }
                        let FileText { rope: text, found } = file;
                        let disk = mark_rope(&text);
                        let _ = actions.send(Action::ConfigRead { path: path.clone(), config });
                        tell_encoding(&actions, &path, found);
                        let _ = actions.send(Action::FileLoaded { path, text, disk: Some(disk) });
                    }
                    // Not ours to show. The desktop knows what opens it, so it
                    // goes there rather than into a tab full of replacement
                    // characters.
                    Ok(None) => {
                        let _ = actions.send(Action::FileIsBinary { path });
                    }
                    Err(e) => {
                        let error = format!("{}: {e}", path.display());
                        load.failed(error.clone());
                        let _ = actions.send(Action::FileFailed { path, error });
                    }
                    }
                }
                FsRequest::ReloadFile { path, binary, encoding, was, known, asked } => {
                    let converted = matches!((encoding, &was), (Some(enc), Some(was)) if now_utf8(&path, enc, was));
                    let encoding = encoding.filter(|_| !converted);
                    let had = was.as_ref().map_or(0, Rope::len_bytes);
                    let read = read_written(&path, had, || read_file(&path, binary, encoding));
                    // The read took as long as it took, and the file may have
                    // been written again while it ran. Whatever arrived
                    // meanwhile is taken in here: if any of it names this file,
                    // what was just read is already a version behind, and it is
                    // dropped unsent — the newer request answers, once, with
                    // what the file says now.
                    queue.extend(rx.try_iter());
                    if !asked && queue.iter().any(|other| other.follows() == Some(path.as_path())) {
                        continue;
                    }
                    match read {
                    Ok(Some(FileText { rope: text, found })) => {
                        // The whole point of reading it: what came back, compared
                        // with what we already have, here on the thread that has
                        // the bytes. A file written with the same contents — a
                        // formatter with nothing to do, a program that saves twice,
                        // one process of this editor writing what another already
                        // holds — stops at this line, and the UI thread pays
                        // nothing: no string across the channel, no rope built from
                        // it, no buffer emptied of its history to arrive back where
                        // it was.
                        let disk = mark_rope(&text);
                        if known != Some(disk) {
                            if converted {
                                let _ = actions.send(Action::EncodingFound { path: path.clone(), encoding: None });
                            }
                            tell_encoding(&actions, &path, found);
                            let compared = was.map(|was| crate::state::document::Compared::new(was, &text));
                            let _ = actions.send(Action::FileReloaded { path, text, disk: Some(disk), compared });
                        }
                    }
                    // A file that has become binary under an open tab: the tab
                    // keeps what it had rather than being handed nonsense, and
                    // says so.
                    Ok(None) => {
                        let _ = actions.send(Action::Error(format!(
                            "{}: no longer text, not reloaded",
                            path.display()
                        )));
                    }
                    // Gone, or unreadable. Only worth saying to somebody who
                    // asked: a file deleted while the editor happened to be
                    // watching its folder is a row disappearing from the tree,
                    // not an error. Gone is still worth knowing — its tab is
                    // now the only copy.
                    Err(e) => {
                        if is_no_file(&path, &e) {
                            let _ = actions.send(Action::FileGone { path: path.clone() });
                        }
                        if asked {
                            let _ = actions.send(Action::Error(format!("{}: {e}", path.display())));
                        } else if !is_no_file(&path, &e) {
                            crate::logfile::note(format!("{}: not read again: {e}", path.display()));
                        }
                    }
                    }
                }
                // Read, marked, and thrown away: what is wanted is the one bit of
                // information the bytes carry, and a modal question is not asked
                // about a file that came back exactly as the buffer has it.
                FsRequest::CheckFile { path, binary, encoding, known } => {
                    let read = read_written(&path, usize::MAX, || read_file(&path, binary, encoding));
                    // And the same again: a question about a version of the
                    // file that has already been overwritten is not asked.
                    queue.extend(rx.try_iter());
                    if queue.iter().any(|other| other.follows() == Some(path.as_path())) {
                        continue;
                    }
                    if let Err(e) = &read
                        && is_no_file(&path, e)
                    {
                        let _ = actions.send(Action::FileGone { path: path.clone() });
                    }
                    if let Ok(Some(FileText { rope: text, .. })) = read {
                        let disk = mark_rope(&text);
                        if known != Some(disk) {
                            // The mark travels with the answer even though the
                            // text does not: what asked may be a file of the
                            // editor's own, and it has to know what the file
                            // holds now or it would ask again about the same
                            // change forever.
                            let _ = actions.send(Action::FileDiffers { path, disk: Some(disk) });
                        }
                    }
                }
                FsRequest::MarkFile { path, encoding } => {
                    if let Ok(Some(FileText { rope: text, .. })) = read_file(&path, true, encoding) {
                        let mark = mark_rope(&text);
                        let _ = actions.send(Action::FileMark { path, mark });
                    }
                }
                req @ (FsRequest::WriteFile { .. } | FsRequest::TakeBack(_) | FsRequest::Create { .. } | FsRequest::Make { .. } | FsRequest::Splice { .. }) => {
                    if let Err(why) = put(req, &actions) {
                        load.failed(why);
                    }
                },
                FsRequest::Locate { request, path, line, character, word } => {
                    let at = read_around(&path, line).and_then(|around| around.place_of(line, character, &word));
                    let _ = actions.send(Action::WordLocated { request, path, at });
                }
                FsRequest::Declared { request, paths, word } => {
                    let found = paths.into_iter().find_map(|path| {
                        let at = declared_in(&std::fs::read_to_string(&path).ok()?, &word)?;
                        Some((path, at))
                    });
                    let _ = actions.send(match found {
                        Some((path, at)) => Action::WordLocated { request, path, at: Some(at) },
                        None => Action::WordUndeclared { request },
                    });
                }
                FsRequest::CommentAbove { request, path, line, character } => {
                    let comment = read_around(&path, line)
                        .and_then(|around| crate::syntax::jsdoc::above(&around.up_to(character)).map(str::to_string));
                    let _ = actions.send(Action::CommentFound { request, comment });
                }
                FsRequest::UndoHistory => {
                    // Read here and asked nothing else: whether an entry still
                    // describes its file is answered by the mark the buffer
                    // already carries, so there is no `stat` per entry and the
                    // UI thread adopts one for a map lookup.
                    let store = crate::user::undo::Store::load();
                    let _ = actions.send(Action::UndoHistoryLoaded(Box::new(store)));
                }
                FsRequest::Crossing(crossing, arrived) => {
                    crossings.push(crossing);
                    let _ = arrived.send(());
                }
                // Listings and watches belong to the tree thread.
                FsRequest::ListDir(..)
                | FsRequest::FoldersIn(_)
                | FsRequest::Watch { .. }
                | FsRequest::Rewatch
                | FsRequest::Check
                | FsRequest::Attend(_)
                | FsRequest::Quiet(_)
                | FsRequest::FindProject { .. }
                | FsRequest::GitHead(_) => {}
                // In its turn, so it is of what the saves before it wrote, and
                // then on its own thread: a big folder must not hold up a save.
                req @ (FsRequest::Rename { .. } | FsRequest::Copy { .. } | FsRequest::Remove { .. }) => {
                    if let Some(req) = quick_rename(req, &actions, &turn) {
                        bulk.send(req);
                    }
                }
                FsRequest::Search(request) => {
                    // A dedicated thread per search: a slow walk over a huge tree
                    // must not delay directory listings or file opens, and one
                    // waiting to be told whether to go on must not hold up a save.
                    let actions = actions.clone();
                    crate::workers::start("fs", move || search(*request, actions));
                }
                FsRequest::FindFiles {
                    roots,
                    query,
                    mode,
                    case,
                    ignore,
                    generation,
                    asked,
                } => {
                    // Its own thread, for the reason the search above has one:
                    // the walk is bounded by the tree, and the tree is the
                    // user's.
                    let actions = actions.clone();
                    crate::workers::start("fs", move || {
                        find_files(&roots, &query, mode, case, &ignore, generation, &asked, actions)
                    });
                }
                // Never sent down this channel: it rides the tree thread, which
                // is the one that answers while the user is waiting.
                FsRequest::Resolve { .. } | FsRequest::Probe { .. } | FsRequest::Names { .. } | FsRequest::Companion { .. } => {}
                FsRequest::DiffDisk { path, ours, encoding } => {
                    let patch = match read_file(&path, false, encoding) {
                        Ok(Some(disk)) => Ok(crate::state::diff::patch(
                            &disk.rope.to_string(),
                            &ours.to_string(),
                            "on disk",
                            "this buffer",
                        )),
                        Ok(None) => Err(format!("{}: no longer text", path.display())),
                        Err(e) => Err(format!("{}: {e}", path.display())),
                    };
                    let _ = actions.send(Action::DiskDiffed { path, patch });
                }
            }
        }
    }
}

/// A file that a save made under a name its own had just left, and what the
/// save wrote in it.
pub struct Stray {
    pub path: PathBuf,
    pub text: Rope,
    pub encoding: Option<crate::state::encoding::Enc>,
    /// The folders made for it, the innermost first.
    pub folders: Vec<PathBuf>,
}

impl Stray {
    /// Take away the file, and the folders that leaves empty. What went last.
    fn take_back(&self) -> std::io::Result<&Path> {
        crate::workers::delete::file(&self.path)?;
        let mut last = self.path.as_path();
        for folder in &self.folders {
            crate::workers::delete::empty_dir(folder)?;
            if folder.exists() {
                break;
            }
            last = folder;
        }
        Ok(last)
    }

    /// Whether the file is still what was written, to the byte, and no link.
    fn is_untouched(&self) -> std::io::Result<bool> {
        let there = std::fs::symlink_metadata(&self.path)?;
        if !there.is_file() {
            return Ok(false);
        }
        let text = self.text.to_string();
        let written = match self.encoding {
            None => text.into_bytes(),
            Some(encoding) => match crate::state::encoding::encode(&text, encoding) {
                Ok(bytes) => bytes,
                Err(_) => return Ok(false),
            },
        };
        Ok(there.len() == written.len() as u64 && std::fs::read(&self.path)? == written)
    }
}

/// Make a folder and those above it that are not there. Which were made, the
/// innermost first; the write that follows says what could not be.
fn make_folders(folder: &Path) -> Vec<PathBuf> {
    let missing: Vec<&Path> = folder.ancestors().take_while(|folder| !folder.as_os_str().is_empty() && !folder.exists()).collect();
    let mut made: Vec<PathBuf> = missing.into_iter().rev().filter(|folder| std::fs::create_dir(folder).is_ok()).map(Path::to_path_buf).collect();
    made.reverse();
    made
}

/// Tell the user why nothing was done at `path`, and whoever asked.
fn refused(actions: &Sender<Action>, path: &Path, why: impl std::fmt::Display) -> Result<(), String> {
    let why = format!("{}: {why}", path.display());
    let _ = actions.send(Action::Error(why.clone()));
    Err(why)
}

/// A text in the encoding of its file, or nothing for one that is as the rope
/// has it.
fn encoded(text: &Rope, encoding: Option<crate::state::encoding::Enc>) -> std::io::Result<Option<Vec<u8>>> {
    let Some(encoding) = encoding else { return Ok(None) };
    crate::state::encoding::encode(&text.to_string(), encoding)
        .map(Some)
        .map_err(|missing| std::io::Error::other(format!("{} has no way to write {missing:?}", encoding.name())))
}

/// Say how a save went. `disk` is what the file holds now, so the notification
/// the write is about to cause is recognised as this write.
fn saved(
    actions: &Sender<Action>,
    save: u64,
    path: PathBuf,
    disk: u64,
    made: Option<Vec<PathBuf>>,
    written: std::io::Result<()>,
    is_denied: fn(&Path, &std::io::Error) -> bool,
) -> Result<(), String> {
    match written {
        Ok(()) => {
            let created = made.is_some().then(|| Action::PathsCreated(vec![path.clone()]));
            let _ = actions.send(Action::FileSaved { save, path, disk: Some(disk), made });
            if let Some(created) = created {
                let _ = actions.send(created);
            }
            Ok(())
        }
        Err(e) => {
            let error = format!("save {}: {e}", path.display());
            let is_denied = is_denied(&path, &e);
            let _ = actions.send(Action::SaveFailed { save, path, error: error.clone(), is_denied });
            Err(error)
        }
    }
}

/// Whether it is only the rights of this user that a write was refused for. On
/// Windows a file marked read-only is refused to anybody.
fn may_administrator_write(path: &Path, why: &std::io::Error) -> bool {
    why.kind() == std::io::ErrorKind::PermissionDenied
        && !path.metadata().is_ok_and(|held| held.is_dir() || cfg!(windows) && held.permissions().readonly())
        && crate::workers::os::administrator::can_be_asked()
}

/// What [`write_as_administrator`] is: a save, by its number, and what goes where.
pub type WriteAsAdministrator = fn(&Sender<Action>, u64, PathBuf, Rope, Option<crate::state::encoding::Enc>);

/// A save by a process of ours that an administrator lets run. On a thread of
/// its own: the system asks for that first, and no other save may wait for it.
pub fn write_as_administrator(actions: &Sender<Action>, save: u64, path: PathBuf, text: Rope, encoding: Option<crate::state::encoding::Enc>) {
    let actions = actions.clone();
    crate::workers::start("fs", move || {
        let is_new = !path.exists();
        let written = encoded(&text, encoding).and_then(|bytes| {
            let staged = crate::disk::aside(|out| match &bytes {
                None => text.chunks().try_for_each(|chunk| out.write_all(chunk.as_bytes())),
                Some(bytes) => out.write_all(bytes),
            })?;
            let written = crate::workers::os::administrator::write(&staged, &path, || {
                Work::new(format!("Saving {}", path.display())).start(&actions)
            });
            crate::disk::discard(&staged);
            written
        });
        // The folders it is in are not told apart from those there were.
        let _ = saved(&actions, save, path, mark_rope(&text), is_new.then(Vec::new), written, |_, _| false);
    });
}

/// A save, a new file or folder, or edits to a file that is not open. What goes
/// wrong has been told to the user, and is answered for the row it is on.
fn put(req: FsRequest, actions: &Sender<Action>) -> Result<(), String> {
    match req {
        FsRequest::Splice { path, edits, since } => return splice(&path, &edits, since, actions),
        FsRequest::Make { path, edits } => return make(&path, &edits, actions),
        FsRequest::TakeBack(stray) => match stray.is_untouched() {
            Ok(true) => match stray.take_back() {
                Ok(last) => notify_parent(actions, last, Touch::Deleted),
                Err(e) => return refused(actions, &stray.path, e),
            },
            // Somebody has written in it since: it is theirs.
            Ok(false) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return refused(actions, &stray.path, e),
        },
                FsRequest::WriteFile { save, path, text, encoding } => {
                    let folders = path.parent().map(make_folders).unwrap_or_default();
                    // Said to be new by whoever looked first: Save As, or a file
                    // deleted while it was open.
                    let new = !path.exists();
                    // A chunk at a time, off the rope, on the thread that was
                    // given it — the UI thread only paid for an O(1) clone.
                    // Never `text.to_string()`: that is a second copy of the
                    // whole file for as long as the write takes, which for the
                    // files worth worrying about is the whole point of a rope.
                    let disk = mark_rope(&text);
                    // Another encoding is a string anyway; it is encoded before
                    // the file is touched, so a character it lacks costs nothing.
                    let written = encoded(&text, encoding).and_then(|bytes| match bytes {
                        None => write_rope(&path, &text),
                        Some(bytes) => crate::disk::replace(&path, |out| out.write_all(&bytes)),
                    });
                    return saved(actions, save, path, disk, new.then_some(folders), written, may_administrator_write);
                }
                // File operations report back as an FsChanged for the containing
                // directory, which is the same path a change from outside takes.
                FsRequest::Create { path, dir } => {
                    let result = if dir {
                        std::fs::create_dir_all(&path)
                    } else {
                        new_file(&path).map(|_| ())
                    };
                    match result {
                        Ok(()) => {
                            notify_parent(actions, &path, Touch::Created);
                            let _ = actions.send(Action::PathsCreated(vec![path.clone()]));
                            if !dir {
                                let _ = actions.send(Action::OpenPath(path));
                            }
                        }
                        Err(e) => return refused(actions, &path, e),
                    }
                }
        _ => {}
    }
    Ok(())
}

/// A rename that is only a rename, done on the spot; anything else is handed
/// back for the thread that has the time.
fn quick_rename(req: FsRequest, actions: &Sender<Action>, turn: &Turn) -> Option<FsRequest> {
    match req {
        // One that is refused is told of as any other is, by who tries again.
        FsRequest::Rename { from, to, replaces: false } if is_taken(&from, &to) => Some(FsRequest::Rename { from, to, replaces: false }),
        FsRequest::Rename { from, to, replaces } => match rename(&from, &to, std::slice::from_ref(turn)) {
            Ok(()) => {
                renamed(actions, &from, &to);
                None
            }
            Err(_) => Some(FsRequest::Rename { from, to, replaces }),
        },
        req => Some(req),
    }
}

/// With nothing of ours open on the disks it is about. `turns` in one order
/// for everybody, so that no two wait for each other.
fn rename(from: &Path, to: &Path, turns: &[Turn]) -> std::io::Result<()> {
    let _turns: Vec<_> = turns.iter().map(take).collect();
    std::fs::rename(from, to)
}

/// Whether something else has the name a file is to go by.
fn is_taken(from: &Path, to: &Path) -> bool {
    to.symlink_metadata().is_ok() && !is_recased(from, to)
}

/// Say that a path has moved.
fn renamed(actions: &Sender<Action>, from: &Path, to: &Path) {
    // Before the listings: a tab still pointing at the old name is a tab whose
    // next save writes the file back into existence where it used to be.
    let _ = actions.send(Action::PathMoved { from: from.to_path_buf(), to: to.to_path_buf() });
    notify_parent(actions, from, Touch::Deleted);
    notify_parent(actions, to, Touch::Created);
    let _ = actions.send(Action::Status(format!(
        "renamed to {}",
        to.file_name().unwrap_or_default().to_string_lossy()
    )));
}

/// The slow thread, and what it still has to do.
pub struct Bulk {
    tx: Sender<Bulky>,
    actions: Sender<Action>,
    /// The paths of each request it has not finished, in their order.
    pending: Arc<Mutex<VecDeque<Vec<PathBuf>>>>,
}

impl Bulk {
    /// `arrivals` is for what is about several disks: it starts when as many
    /// have said that all they were asked before it is done.
    /// `turns` are those of the disks it is about, in the order of their names.
    fn spawn(actions: Sender<Action>, turns: Vec<Turn>, arrivals: Option<(Receiver<()>, usize)>) -> Bulk {
        let (tx, rx) = crossbeam_channel::unbounded::<Bulky>();
        let rows = actions.clone();
        let pending: Arc<Mutex<VecDeque<Vec<PathBuf>>>> = Default::default();
        let done = pending.clone();
        crate::workers::start("fs-bulk", move || {
                if let Some((arrivals, disks)) = arrivals {
                    // One that is gone says no more, and has nothing left to do.
                    for () in arrivals.iter().take(disks) {}
                }
                for req in rx {
                    let Bulky { req, task, cancel } = req;
                    bulk(req, task, cancel, &actions, &turns);
                    done.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
                }
            });
        Bulk { tx, pending, actions: rows }
    }

    fn send(&self, req: FsRequest) {
        let paths = req.changes().into_iter().map(Path::to_path_buf).collect();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).push_back(paths);
        // Listed from here, so what waits its turn is seen and can be called off.
        let cancel = Arc::new(AtomicBool::new(false));
        let work = match &req {
            // One item goes in one call, which nothing can stop half way.
            FsRequest::Remove { paths, .. } if paths.len() < 2 => work_of(&req),
            _ => work_of(&req).stopped_at(&cancel),
        };
        let task = work.start(&self.actions);
        let _ = self.tx.send(Bulky { req, task, cancel });
    }

    fn is_idle(&self) -> bool {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Whether `req` changes something it has still to work on.
    fn is_about(&self, req: &FsRequest) -> bool {
        let paths = req.changes();
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.iter().flatten().any(|held| paths.iter().any(|p| p.starts_with(held) || held.starts_with(p)))
    }
}

/// A bulk request, with its row and what stops it.
struct Bulky {
    req: FsRequest,
    task: Reporter,
    cancel: Arc<AtomicBool>,
}

/// What a bulk request is called on the list.
fn work_of(req: &FsRequest) -> Work {
    let name = |path: &Path| path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    match req {
        FsRequest::Rename { from, to, .. } if from.parent() == to.parent() => Work::new(format!("Renaming {}", name(from))),
        FsRequest::Rename { from, .. } => Work::new(format!("Moving {}", name(from))),
        FsRequest::Copy { from, .. } => Work::new(format!("Copying {}", name(from))),
        FsRequest::Remove { paths, permanent } => {
            let what = match paths.as_slice() {
                [one] => name(one),
                many => format!("{} items", many.len()),
            };
            match permanent {
                true => Work::new(format!("Deleting {what}")),
                false => Work::new(format!("Moving {what} to the trash")),
            }
            .total(paths.len() as u64)
        }
        _ => Work::new("Saving").passing(),
    }
}

/// What went wrong, or that it was only stopped, which needs no box.
fn failed(cancel: &AtomicBool, message: String) -> Action {
    match cancel.load(Ordering::Relaxed) {
        true => Action::Status(message),
        false => Action::Error(message),
    }
}

/// What is bounded by the user's disk rather than by one file: copies, moves
/// between disks, and deletions. One at a time, in the order they were asked.
fn bulk(req: FsRequest, mut task: Reporter, cancel: Arc<AtomicBool>, actions: &Sender<Action>, turns: &[Turn]) {
        match req {
            FsRequest::Rename { from, to, replaces } => {
                // Instant, unless the two ends are on different disks: a copy
                // of every byte, and then a deletion.
                let moved = match !replaces && is_taken(&from, &to) {
                    true => Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} is there already", to.display()))),
                    false => move_path(&from, &to, &mut Copying::new(&mut task, &cancel), turns),
                };
                task.finish(Ended::of(&moved, &cancel));
                match moved {
                    Ok(()) => renamed(actions, &from, &to),
                    Err(e) => {
                        let _ = actions.send(failed(&cancel, format!("rename {}: {e}", from.display())));
                        notify_parent(actions, &to, Touch::Changed);
                    }
                }
            }
            FsRequest::Copy { from, to } => {
                // Bytes rather than files, because that is what the time is
                // proportional to. Weighing walks what was asked to be copied,
                // and copying it means visiting all of it anyway.
                task.resize(weigh(&from, &cancel));
                let copied = copy_path(&from, &to, &mut Copying::new(&mut task, &cancel));
                task.finish(Ended::of(&copied, &cancel));
                match copied {
                    Ok(()) => {
                        notify_parent(actions, &to, Touch::Created);
                        let _ = actions.send(Action::PathsCreated(vec![to.clone()]));
                        let _ = actions.send(Action::Status(format!(
                            "copied to {}",
                            to.file_name().unwrap_or_default().to_string_lossy()
                        )));
                    }
                    Err(e) => {
                        let _ = actions.send(failed(&cancel, format!("copy {}: {e}", from.display())));
                        notify_parent(actions, &to, Touch::Changed);
                    }
                }
            }
            FsRequest::Remove { paths, permanent } => {
                // Deleting is the one thing the editor does that its own undo
                // cannot take back, so it goes to the desktop's trash, where
                // the file manager can put it back. Whether there *is* a trash
                // is not asked in advance and not remembered: it is per path
                // and it changes under us — a file on a stick with no writable
                // `.Trash-$uid`, a container with no data directory — so the
                // filesystem is asked by trying, and the ones it refuses come
                // back as a second question. That is also why nothing here
                // falls through to `remove_file` on its own: permanent means
                // the user answered that question.
                let mut removed: Vec<PathBuf> = Vec::new();
                let mut refused: Vec<PathBuf> = Vec::new();
                let mut reason = String::new();
                let mut ended = Ended::Done;
                // Counted in paths, not in bytes: what a trash takes is a
                // rename, and what a permanent delete of a folder takes is
                // its entries — neither is proportional to how big the
                // files are.
                for path in paths {
                    // Between one and the next. What has gone has gone.
                    if cancel.load(Ordering::Relaxed) {
                        ended = Ended::Stopped;
                        break;
                    }
                    task.advance(1, || {
                        path.file_name().unwrap_or_default().to_string_lossy().into_owned()
                    });
                    // Asked here as well as inside the three operations, which
                    // all refuse it too: without this a path the filter stops
                    // would look to the loop below like a path the *trash*
                    // stopped, and the user would be offered the permanent
                    // deletion of something nothing here will ever delete.
                    if let Some(why) = delete::too_dangerous_to_delete(&path) {
                        ended = Ended::Failed(why.clone());
                        let _ = actions.send(Action::Error(why));
                        continue;
                    }
                    if !permanent {
                        match delete::to_trash(&path) {
                            Ok(()) => {
                                notify_parent(actions, &path, Touch::Deleted);
                                removed.push(path);
                            }
                            Err(e) => {
                                if reason.is_empty() {
                                    reason = e.to_string();
                                }
                                ended = Ended::Failed(e.to_string());
                                refused.push(path);
                            }
                        }
                        continue;
                    }
                    match delete::any(&path) {
                        Ok(()) => {
                            notify_parent(actions, &path, Touch::Deleted);
                            removed.push(path);
                        }
                        Err(e) => {
                            let why = format!("delete {}: {e}", path.display());
                            ended = Ended::Failed(why.clone());
                            let _ = actions.send(Action::Error(why));
                        }
                    }
                }
                task.finish(ended);
                // The views onto what has just gone: sent before the
                // status line says so, so the tab is already away when the
                // message about it appears.
                if !removed.is_empty() {
                    let _ = actions.send(Action::PathsDeleted(removed.clone()));
                }
                match (removed.as_slice(), permanent) {
                    ([], _) => {}
                    ([one], false) => {
                        let _ = actions
                            .send(Action::Status(format!("moved {} to the trash", one.display())));
                    }
                    (many, false) => {
                        let _ = actions.send(Action::Status(format!(
                            "moved {} items to the trash",
                            many.len()
                        )));
                    }
                    ([one], true) => {
                        let _ =
                            actions.send(Action::Status(format!("deleted {}", one.display())));
                    }
                    (many, true) => {
                        let _ =
                            actions.send(Action::Status(format!("deleted {} items", many.len())));
                    }
                }
                if !refused.is_empty() {
                    let _ = actions.send(Action::TrashUnavailable {
                        paths: refused,
                        reason,
                    });
                }
            }
            req => {
                if let Err(why) = put(req, actions) {
                    task.failed(why);
                }
            }
        }
}

/// Report a path we just changed ourselves, so the tree refreshes without
/// waiting out the watcher's debounce. Same shape as a change from outside.
fn notify_parent(actions: &Sender<Action>, path: &Path, touch: Touch) {
    let _ = actions.send(Action::FsChanged(vec![(path.to_path_buf(), touch)]));
}

/// What branch the repository holding `dir` is on, if any.
///
/// Read out of the repository rather than asked of `git`: spawning a process
/// to learn one line costs milliseconds and a fork of an editor that may be
/// holding a gigabyte, and this is one open and one short read. It is also the
/// only way that works when git is not installed at all.
///
/// The walk is *up*, so it costs the depth of the file's path and nothing to
/// do with the size of the repository. `None` means no repository above it —
/// which is most of the filesystem, and is not an error.
fn git_branch(dir: &Path) -> Option<String> {
    let git_dir = head_dir(dir)?;
    match git_dir.join(REFTABLE).is_dir() {
        true => head_from_git(dir),
        false => head_of(&git_dir),
    }
}

/// Where a repository of reftables keeps its references, `HEAD` among them,
/// and the file there each change to one rewrites.
const REFTABLE: &str = "reftable";
pub const TABLES: &str = "tables.list";

/// The branch, or the short hash of a detached `HEAD`, asked of git: a table
/// of references is git's own format, and its `HEAD` file is a placeholder.
fn head_from_git(dir: &Path) -> Option<String> {
    let ask = |args: &[&str]| {
        let out = crate::workers::program::git()
            .ok()?
            .args(args)
            .current_dir(dir)
            .stdin(std::process::Stdio::null())
            .env("GIT_OPTIONAL_LOCKS", "0")
            .output()
            .ok()
            .filter(|out| out.status.success())?;
        let said = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!said.is_empty()).then_some(said)
    };
    ask(&["symbolic-ref", "--quiet", "--short", "HEAD"]).or_else(|| ask(&["rev-parse", "--short", "HEAD"]))
}

/// The directory a repository's `HEAD` is actually in.
///
/// Usually `<root>/.git`. A worktree or a submodule keeps a *file* there
/// naming the real directory, and its own `HEAD` is the branch that worktree
/// is on — which is the answer for a file inside it.
///
/// It is also the directory to *watch*: a branch switched from a terminal is a
/// write to this one file, and one non-recursive watch on the folder holding
/// it is how the status line hears about it.
///
/// The walk is *up*, so it costs the depth of the path and nothing to do with
/// the size of the repository. `None` means no repository above it — which is
/// most of the filesystem, and is not an error.
fn head_dir(dir: &Path) -> Option<PathBuf> {
    let mut current = Some(dir);
    while let Some(dir) = current {
        let dot = dir.join(".git");
        if dot.is_dir() {
            return Some(dot);
        }
        if dot.is_file() {
            let text = std::fs::read_to_string(&dot).ok()?;
            let named = text.split_once("gitdir:").map(|(_, rest)| rest.trim())?;
            return Some(match Path::new(named).is_absolute() {
                true => PathBuf::from(named),
                false => dir.join(named),
            });
        }
        current = dir.parent();
    }
    None
}

/// The branch named by the `HEAD` of a repository directory. A detached HEAD
/// holds a hash instead, and is reported as its first seven characters —
/// which is what the user is looking at when they wonder why nothing they
/// commit is on a branch.
fn head_of(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref:") {
        Some(reference) => {
            let reference = reference.trim();
            let name = reference.strip_prefix("refs/heads/").unwrap_or(reference);
            (!name.is_empty()).then(|| name.to_string())
        }
        // Detached: a hash, and nothing else on the line.
        None => (head.len() >= 7 && head.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| head[..7].to_string()),
    }
}

/// What a name is put in order by: no capitals, and accents beside their letters.
fn name_order(name: &str) -> (String, String) {
    let name = name.to_lowercase();
    (crate::state::haystack::order(&name).0.into_owned(), name)
}

/// What puts an entry in its place in a folder, ending in its name.
type Standing = (bool, std::cmp::Reverse<Option<std::time::SystemTime>>, String, (String, String));

fn place_in(entry: &FsEntry, written: Option<std::time::SystemTime>, order: crate::state::filetree::Order) -> Standing {
    use crate::user::settings::TreeOrder;
    // A folder has no extension: what is after its dot is its name.
    let extension = match order.by {
        TreeOrder::Extension if !entry.is_dir => Path::new(&entry.name).extension().map(|ending| ending.to_string_lossy().to_lowercase()),
        _ => None,
    };
    let (folded, name) = name_order(&entry.name);
    let folded = if order.is_by_digit { folded } else { with_numbers(&folded) };
    (!order.is_mixed && !entry.is_dir, std::cmp::Reverse(written), extension.unwrap_or_default(), (folded, name))
}

/// A name whose numbers compare as numbers: each with how long it is before it,
/// where a digit was, so it stays between what digits are between.
fn with_numbers(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut rest = name;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, from) = rest.split_at(at);
        let (digits, after) = from.split_at(from.find(|c: char| !c.is_ascii_digit()).unwrap_or(from.len()));
        let number = digits.trim_start_matches('0');
        out.push_str(before);
        out.push('0');
        out.extend(char::from_u32(number.len() as u32 + 1));
        out.push_str(number);
        rest = after;
    }
    out + rest
}

/// One directory, everything in it. A plain `read_dir`, deliberately: the
/// sidebar shows the filesystem, not a filtered view of it — no hidden-file
/// rule, no `.gitignore`, no `.git` special case. Beyond being what the user
/// asked to see, it is also the cheap way to answer: an ignore-aware walk
/// reads and compiles the ignore files of every parent directory on *every*
/// listing, to decide something the sidebar does not act on.
fn list_dir(dir: &Path, order: crate::state::filetree::Order) -> DirListing {
    use crate::user::settings::TreeOrder;
    let mut entries = Vec::new();
    let reader = match crate::disk::listed(dir) {
        Ok(reader) => reader,
        Err(e) => {
            return DirListing {
                entries: Vec::new(),
                is_link: dir.is_symlink(),
                error: Some(match e.kind() {
                    std::io::ErrorKind::NotFound => Unlisted::Missing,
                    _ => Unlisted::Refused(e.to_string()),
                }),
            }
        }
    };

    for (name, entry) in reader {
        let kind = entry.file_type().ok();
        let is_link = kind.is_some_and(|k| k.is_symlink());
        // A symlink's own type says nothing about what it points at, and a
        // link to a folder is a folder to open. One extra stat, and only for
        // links.
        let is_dir = if is_link {
            entry.path().is_dir()
        } else {
            kind.is_some_and(|k| k.is_dir())
        };
        // One more look at each, and only for who wants to know.
        let written = match order.by {
            TreeOrder::Modified => entry.metadata().and_then(|meta| meta.modified()).ok(),
            _ => None,
        };
        let entry = FsEntry { path: dir.join(&name), name: name.to_string_lossy().into_owned(), is_dir, is_link };
        // Worked out once a name, and not once a comparison.
        entries.push((place_in(&entry, written, order), std::sync::Arc::new(entry)));
    }

    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    let entries = entries.into_iter().map(|(_, entry)| entry).collect();

    DirListing {
        entries,
        is_link: dir.is_symlink(),
        error: None,
    }
}

/// How many lines at a declaration are read looking for a word in it.
///
/// A declaration is its own line and the few that continue it — a signature
/// broken over its parameters, a class header with its type arguments under
/// it. Past that the file has moved on to the next thing, and a name found
/// down there is a different declaration's, not this one's.
pub const LOCATE_LINES: usize = 64;

/// The lines at a declaration and the ones above it, each ending in a break.
pub struct Around {
    pub above: String,
    pub from: String,
}

impl Around {
    /// The text up to a UTF-16 column of the line the declaration is on.
    fn up_to(&self, character: usize) -> String {
        let mut left = character;
        let before = self.from.chars().take_while(|c| {
            let fits = *c != '\n' && left >= c.len_utf16();
            left = left.saturating_sub(c.len_utf16());
            fits
        });
        self.above.chars().chain(before).collect()
    }

    /// Where a word an answer says is written, for a name declared at `line`:
    /// on that line, else among the tags of its comment, else further on.
    pub fn place_of(&self, line: usize, character: usize, word: &str) -> Option<(usize, usize)> {
        let below = || word_place(&self.from, word).map(|(down, column)| (line + down, column));
        let own = self.from.split_inclusive('\n').next().unwrap_or_default();
        if word_place(own, word).is_some() {
            return below();
        }
        let text = self.up_to(character);
        let tagged = crate::syntax::jsdoc::tags_above(&text).and_then(|tags| {
            let at = tags.start + word_byte(&text[tags.clone()], word)?;
            let (down, column) = place_at(&text, at);
            Some((line - self.above.lines().count() + down, column))
        });
        tagged.or_else(below)
    }
}

/// Read what is around a line, or `None` when the file cannot be read or is
/// not text. Read in passing up to there, and only what is wanted held: a 40 MB
/// `lib.dom.d.ts` costs a sequential read and never a rope of it.
fn read_around(path: &Path, line: usize) -> Option<Around> {
    use std::io::BufRead;
    let mut lines = std::io::BufReader::new(std::fs::File::open(path).ok()?).lines();
    let mut held = std::collections::VecDeque::new();
    for _ in 0..line {
        if held.len() == crate::syntax::jsdoc::LINES_ABOVE {
            held.pop_front();
        }
        held.push_back(lines.next()?.ok()? + "\n");
    }
    let mut from = String::new();
    for line in lines.take(LOCATE_LINES) {
        from.push_str(&line.ok()?);
        from.push('\n');
    }
    Some(Around { above: held.into_iter().collect(), from })
}

/// Where a declaration file declares a name at its outermost level: the line
/// and the column of the name.
fn declared_in(text: &str, word: &str) -> Option<(usize, usize)> {
    const KINDS: &[&str] = &["interface ", "type ", "class ", "namespace ", "abstract class ", "var ", "let ", "const ", "function ", "enum "];
    text.lines().enumerate().find_map(|(row, line)| {
        let bare = line.strip_prefix("export ").unwrap_or(line);
        let bare = bare.strip_prefix("declare ").unwrap_or(bare);
        let name = KINDS.iter().find_map(|kind| bare.strip_prefix(kind))?;
        let after = name.strip_prefix(word)?;
        let whole = !after.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$'));
        whole.then(|| (row, line.len() - name.len()))
    })
}

/// Where a word is written in a window of lines: how far down it is, and the
/// UTF-16 column it starts at — which is what a language server is asked in.
///
/// A whole word, never a run inside a longer name: `Element` must not match
/// the `Element` in `DOMElement`, or the chase lands on a type nobody pointed
/// at. The first occurrence wins, and the window starts at the declaration, so
/// that is the nearest one to what the answer was composed from.
fn word_place(window: &str, word: &str) -> Option<(usize, usize)> {
    word_byte(window, word).map(|at| place_at(window, at))
}

/// The line and the UTF-16 column of a byte of `text`.
fn place_at(text: &str, at: usize) -> (usize, usize) {
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    (text[..start].matches('\n').count(), text[start..at].chars().map(char::len_utf16).sum())
}

fn word_byte(text: &str, word: &str) -> Option<usize> {
    let boundary = |c: Option<char>| !c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    text.match_indices(word)
        .map(|(at, _)| at)
        .find(|at| boundary(text[..*at].chars().next_back()) && boundary(text[at + word.len()..].chars().next()))
}

/// A file as read. `found` is the encoding it turned out to be in, when nobody
/// asked for one and it is not UTF-8.
#[derive(Debug, PartialEq)]
struct FileText {
    rope: Rope,
    found: Option<crate::state::encoding::Enc>,
}

/// A file whose bytes do not say what it is written in, read as its project
/// says it is: one that was guessed at, or one in ASCII, which is any of them.
fn read_as_said(path: &Path, file: FileText, charset: crate::state::encoding::Enc) -> FileText {
    use crate::state::encoding;
    let is_ascii = || file.rope.len_chars() > 0 && file.rope.chunks().all(str::is_ascii);
    let is_open = match file.found {
        Some(found) => !found.is_utf16(),
        None => is_ascii(),
    };
    let Some(charset) = encoding::stored(charset).filter(|charset| is_open && !charset.is_utf16() && file.found != Some(*charset)) else {
        return file;
    };
    let read = std::fs::read(path).ok().and_then(|bytes| {
        let text = encoding::decode(&bytes, charset);
        (encoding::encode(&text, charset).ok()? == bytes).then(|| FileText { rope: Rope::from_str(&text), found: Some(charset) })
    });
    read.unwrap_or(file)
}

/// Say what a file turned out to be written in, ahead of its text.
fn tell_encoding(actions: &Sender<Action>, path: &Path, found: Option<crate::state::encoding::Enc>) {
    if let Some(encoding) = found {
        let _ = actions.send(Action::EncodingFound { path: path.to_path_buf(), encoding: Some(encoding) });
    }
}

/// Whether a file read in `enc` has been turned into UTF-8 since. Only when
/// what it held before was not UTF-8 as well: then the bytes say nothing, and
/// what somebody chose stands.
fn now_utf8(path: &Path, enc: crate::state::encoding::Enc, was: &Rope) -> bool {
    holds_utf8(path) && crate::state::encoding::encode(&was.to_string(), enc).is_ok_and(|bytes| std::str::from_utf8(&bytes).is_err())
}

/// Whether what is in a file can only be UTF-8, by what is not ASCII in it.
fn holds_utf8(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| !bytes.is_ascii() && std::str::from_utf8(&bytes).is_ok())
}

/// A file as it was this long ago is taken to be all there.
pub(crate) const REST: Duration = Duration::from_millis(20);

/// Read a file somebody may be halfway through writing, empty or cut short.
/// One with less in it than there was is read again until it stands still, or
/// until it plainly will not.
fn read_written(
    path: &Path,
    had: usize,
    read: impl Fn() -> std::io::Result<Option<FileText>>,
) -> std::io::Result<Option<FileText>> {
    const TRIES: usize = 10;
    let stamp = || std::fs::metadata(path).ok().map(|meta| (meta.len(), meta.modified().ok()));
    let mut was = stamp();
    for _ in 0..TRIES {
        let found = read();
        if !matches!(&found, Ok(Some(file)) if file.rope.len_bytes() < had) {
            return found;
        }
        std::thread::sleep(REST);
        let is = stamp();
        if is == was {
            return found;
        }
        was = is;
    }
    read()
}

/// The file's text, or `None` when it has none: a binary.
///
/// A text editor showing a PNG as a screenful of replacement characters is
/// answering a question nobody asked. The one thing that reliably tells the two
/// apart without knowing every format is a NUL byte — no text encoding this
/// editor can show puts one in the middle of a document, and essentially every
/// binary format has one in its first few hundred bytes. Read here rather than
/// guessed from the extension, because the extension is a name and this is the
/// file.
/// `binary` is the caller saying it wants the bytes even so — what
/// `binary_files: "open"` means. Then there is no such thing as a file this
/// cannot show, only one that is not worth looking at.
///
/// With the text comes the encoding it was found to be in, when that is not
/// the one asked for: what a save of it has to write.
/// Whether a file starts as no text does.
fn is_binary(path: &Path) -> bool {
    let head = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).and_then(|_| {
        let mut head = Vec::with_capacity(BINARY_SNIFF);
        std::fs::File::open(path).ok()?.take(BINARY_SNIFF as u64).read_to_end(&mut head).ok()?;
        Some(head)
    });
    head.is_some_and(|head| head.contains(&0) || std::str::from_utf8(&head).is_err_and(|err| err.error_len().is_some()))
}

fn read_file(path: &Path, binary: bool, encoding: Option<crate::state::encoding::Enc>) -> std::io::Result<Option<FileText>> {
    use std::io::Read;

    // Opening a pipe waits for somebody to write to it, and all that is asked
    // of its disk behind it.
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("not a file"));
    }

    // Read whole, in whatever it turns out to be. The slow way: two copies of
    // the file, one of them discarded. Everything below is about not coming
    // here.
    let detected = |path: &Path| -> std::io::Result<Option<FileText>> {
        let (text, found) = crate::state::encoding::detect(std::fs::read(path)?);
        Ok(Some(FileText { rope: Rope::from_str(&text), found }))
    };

    // Asked for by name: no sniffing, since UTF-16 is full of NULs.
    if let Some(encoding) = encoding {
        let bytes = std::fs::read(path)?;
        let rope = Rope::from_str(&crate::state::encoding::decode(&bytes, encoding));
        // Whether it is marked is the file's to say.
        let found = Some(encoding.as_in(&bytes)).filter(|found| *found != encoding);
        return Ok(Some(FileText { rope, found }));
    }

    let file = std::fs::File::open(path)?;
    // The header, and only the header: enough to answer the binary question,
    // and handed to the rope afterwards rather than read twice.
    let mut head = Vec::with_capacity(BINARY_SNIFF);
    (&file).take(BINARY_SNIFF as u64).read_to_end(&mut head)?;
    if crate::state::encoding::utf16_of(&head).is_some() {
        return detected(path);
    }
    let nul = head.contains(&0);
    // Not ours to show. The desktop knows what opens it.
    if !binary && nul {
        return Ok(None);
    }
    // Asked for anyway — `binary_files: "open"`. A NUL is valid UTF-8 but what
    // surrounds it in a real binary is not, so the rope would refuse this and
    // send it here in a moment; it goes now, and the file is read once.
    if nul {
        return detected(path);
    }

    // Straight into the rope, off the file. Nothing here ever holds the whole
    // file as a `String`: that was a second copy of every byte — a hundred
    // megabytes of peak for a fifty megabyte file — and then a *third* while
    // the UI thread built the rope from it. Measured on 50 MB: 108 MB of peak
    // and 97 ms of frame loop, against 57 MB and none.
    let long = file.metadata()?.len();
    let read = match long >= PART_BYTES * 2 {
        true => read_in_parts(&file, long),
        false => Rope::from_reader(std::io::BufReader::new(std::io::Cursor::new(head).chain(&file))),
    };
    match read {
        Ok(rope) => Ok(Some(FileText { rope, found: None })),
        // Not UTF-8 after all — a Latin-1 log, a file half-written by
        // something that does not care. The rare path now, rather than the one
        // every file took.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => detected(path),
        Err(e) => Err(e),
    }
}

/// The least of a file worth a thread of its own.
const PART_BYTES: u64 = 4 * 1024 * 1024;

/// A long file, read by several threads at once and joined.
fn read_in_parts(file: &std::fs::File, long: u64) -> std::io::Result<Rope> {
    let parts = (long / PART_BYTES).min(threads() as u64);
    let mut starts = vec![0];
    for part in 1..parts {
        starts.push(cut_near(file, long / parts * part)?);
    }
    // The last reads to wherever the file ends by then.
    let ends = starts[1..].iter().copied().chain([u64::MAX]);
    let parts: Vec<(u64, u64)> = starts.iter().copied().zip(ends).collect();
    let read = crate::workers::at_once(&parts, |&(at, end)| Rope::from_reader(std::io::BufReader::with_capacity(256 * 1024, Part { file, at, end })));
    let mut whole = Rope::new();
    for part in read {
        match part {
            Ok(part) => whole.append(part),
            // It got shorter meanwhile, so the parts would not meet: read as it is now.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return Rope::from_reader(std::io::BufReader::new(Part { file, at: 0, end: u64::MAX }));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(whole)
}

/// How many threads reading, hashing or searching may use.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, usize::from).clamp(1, 8)
}

/// The first place at or after `at` that is inside no character and no `\r\n`.
/// Bytes that are not UTF-8 may be cut anywhere: whoever reads them says so.
fn cut_near(file: &std::fs::File, at: u64) -> std::io::Result<u64> {
    let mut near = [0; 8];
    let read = read_at(file, &mut near, at)?;
    let cut = near[..read].iter().position(|byte| byte & 0xC0 != 0x80 && *byte != b'\n');
    // Only breaks here: past the first of them is between two.
    let cut = cut.or_else(|| near[..read].iter().position(|byte| *byte == b'\n').map(|nl| nl + 1));
    Ok(at + cut.unwrap_or(0) as u64)
}

/// A stretch of a file, read without moving where the file itself is.
struct Part<'a> {
    file: &'a std::fs::File,
    at: u64,
    end: u64,
}

impl std::io::Read for Part<'_> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let wanted = into.len().min(usize::try_from(self.end - self.at).unwrap_or(usize::MAX));
        let read = read_at(self.file, &mut into[..wanted], self.at)?;
        if read == 0 && wanted > 0 && self.end != u64::MAX {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        self.at += read as u64;
        Ok(read)
    }
}

#[cfg(unix)]
fn read_at(file: &std::fs::File, into: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, into, at)
}

#[cfg(windows)]
fn read_at(file: &std::fs::File, into: &mut [u8], at: u64) -> std::io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, into, at)
}

/// Write a rope to a file, a chunk at a time.
///
/// What `std::fs::write` would do, without the `String` in the middle: a rope
/// is already the bytes in order, so they go straight into a buffered writer.
/// Beside the file and renamed over it: see [`crate::disk::replace`].
fn write_rope(path: &Path, text: &Rope) -> std::io::Result<()> {
    crate::disk::replace(path, |out| {
        text.chunks().try_for_each(|chunk| out.write_all(chunk.as_bytes()))
    })
}

/// The mark of a text: one number that says "this is what was on disk".
///
/// Taken where the bytes already are — the worker that read or wrote them —
/// so nothing is measured twice and the UI thread never scans a file to find
/// out whether it changed. A hash and not a timestamp, because a timestamp
/// says when something was written and this has to answer *what* was written:
/// two processes, a rewrite of identical contents, and a clock with a second's
/// resolution all get the same, correct answer from the text itself.
///
/// Which hash it is is of no consequence beyond being fast and not colliding
/// by accident. It is written down in one place — the stamp on an undo
/// history, which is a cache — and a build whose hasher answers differently
/// loses those histories rather than misusing them.
pub(crate) fn mark(text: &str) -> u64 {
    mark_rope(&Rope::from_str(text))
}

/// How much of a text is hashed in one go.
const MARK_BYTES: usize = 1024 * 1024;

/// The same mark, for text that is already a rope — which is what a file read
/// and a file about to be written both hold.
///
/// A long text is hashed a block at a time on several threads, and its mark is
/// the hash of theirs. The blocks are cut by bytes, so how the rope happens to
/// have chopped the text into chunks cannot be visible.
pub(crate) fn mark_rope(text: &Rope) -> u64 {
    let long = text.len_bytes();
    if long <= MARK_BYTES {
        return mark_block(text, 0);
    }
    let blocks = long.div_ceil(MARK_BYTES);
    let each = blocks.div_ceil(threads());
    let runs: Vec<_> = (0..blocks).step_by(each).map(|first| first..blocks.min(first + each)).collect();
    let marks = crate::workers::at_once(&runs, |run| run.clone().map(|block| mark_block(text, block * MARK_BYTES)).collect::<Vec<_>>());
    let marks: Vec<u64> = marks.into_iter().flatten().collect();
    let mut whole = std::hash::DefaultHasher::new();
    std::hash::Hash::hash(&marks, &mut whole);
    std::hash::Hasher::finish(&whole)
}

/// The hash of the block that starts at byte `from`.
fn mark_block(text: &Rope, from: usize) -> u64 {
    use std::hash::Hasher;
    let to = text.len_bytes().min(from + MARK_BYTES);
    let (chunks, first, _, _) = text.chunks_at_byte(from);
    let mut skipped = from - first;
    let mut left = to - from;
    let mut hasher = std::hash::DefaultHasher::new();
    for chunk in chunks {
        let bytes = &chunk.as_bytes()[std::mem::take(&mut skipped)..];
        let bytes = &bytes[..bytes.len().min(left)];
        hasher.write(bytes);
        left -= bytes.len();
        if left == 0 {
            break;
        }
    }
    // What `Hash for str` writes its 0xff for: without something after the
    // bytes, a file ending where another file's contents carry on would hash
    // the same as its own prefix.
    hasher.write_usize(to - from);
    hasher.finish()
}

/// How much of a file is looked at to decide whether it is text. A header is
/// all any format needs to give itself away, and reading the whole of a 4GB
/// disk image to find that out would be the cost this editor exists to avoid.
const BINARY_SNIFF: usize = 8192;

/// Copy a file, or a directory and everything under it. A recursive walk, but
/// on a worker and only because the user asked for exactly this.
/// Move a path, including the two cases a plain rename refuses: another
/// filesystem — a cut pasted from a different disk, which is most of what a
/// file manager does — and a destination directory that already exists, which
/// is a merge. Both are a copy followed by removing the source, and the source
/// only goes once the copy is there.
fn move_path(from: &Path, to: &Path, copying: &mut Copying, turns: &[Turn]) -> std::io::Result<()> {
    copying.go_on()?;
    // Over something, it is refused however long anybody waits.
    let is_there = cfg!(windows) && to.symlink_metadata().is_ok() && !is_one(from, to);
    let renamed = match is_there {
        true => rename(from, to, turns),
        false => crate::disk::patiently(|| rename(from, to, turns)),
    };
    match renamed {
        Ok(()) => Ok(()),
        Err(refused) => {
            // Any other refusal — a folder that may not be written — is the
            // answer: copying round it would empty a folder it cannot remove.
            use std::io::ErrorKind::{AlreadyExists, CrossesDevices, DirectoryNotEmpty};
            let merge = matches!(refused.kind(), AlreadyExists | DirectoryNotEmpty)
                || (cfg!(windows) && from.is_dir() && to.is_dir());
            // Merged into itself, a folder would be written over and deleted.
            if (!merge && refused.kind() != CrossesDevices) || is_one(from, to) {
                return Err(refused);
            }
            // Only now is there anything to weigh: the rename that did not
            // work cost one syscall, and a stat walk before it would have been
            // paid by every rename in the editor to say nothing.
            copying.task.resize(weigh(from, copying.cancel));
            copy_path(from, to, copying)?;
            // This arm deletes the source, so it answers to the filter like
            // every other deletion — and it is reached after the copy, which
            // is what makes refusing safe here: nothing is lost, the move
            // simply stops as a copy and reports why.
            delete::any(from)
        }
    }
}

/// A copy being made: where it says how far it is, and what stops it.
struct Copying<'a> {
    task: &'a mut Reporter,
    cancel: &'a AtomicBool,
    /// The folders links led to that are being copied in place of the link.
    led: Vec<PathBuf>,
    /// What was not there before, in the order it was made: what a copy that
    /// is stopped takes away again.
    made: Vec<PathBuf>,
}

impl Copying<'_> {
    fn new<'a>(task: &'a mut Reporter, cancel: &'a AtomicBool) -> Copying<'a> {
        Copying { task, cancel, led: Vec::new(), made: Vec::new() }
    }

    fn go_on(&self) -> std::io::Result<()> {
        match self.cancel.load(Ordering::Relaxed) {
            true => Err(std::io::Error::other("stopped")),
            false => Ok(()),
        }
    }

    /// About to write at `to`, which is ours to take away only if it is new.
    fn making(&mut self, to: &Path) {
        if to.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
            self.made.push(to.to_path_buf());
        }
    }

    /// Take back what was made. Never a folder with anything else in it.
    fn undo(&mut self) -> std::io::Result<()> {
        for path in self.made.drain(..).rev() {
            match path.symlink_metadata() {
                Ok(there) if there.is_dir() => delete::empty_dir(&path)?,
                Ok(_) => delete::file(&path)?,
                Err(_) => {}
            }
        }
        Ok(())
    }
}

/// Copy a file or a folder. One that is stopped leaves nothing it made behind;
/// one that fails leaves what it got to.
fn copy_path(from: &Path, to: &Path, copying: &mut Copying) -> std::io::Result<()> {
    let copied = copy_through(from, to, copying).and_then(|()| copying.go_on());
    if copied.is_err() && copying.go_on().is_err() {
        copying.undo().map_err(|e| std::io::Error::new(e.kind(), format!("stopped, but part of the copy is still there: {e}")))?;
    }
    copied
}

fn copy_through(from: &Path, to: &Path, copying: &mut Copying) -> std::io::Result<()> {
    copying.go_on()?;
    // What is at this name, not what it leads to: a link is copied as a link,
    // or one pointing up its own folder would be copied until the path is full.
    let kind = std::fs::symlink_metadata(from)?.file_type();
    if !kind.is_dir() {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if kind.is_symlink() {
            return copy_link(from, to, copying);
        }
        return copy_file(from, to, copying);
    }
    copying.making(to);
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_through(&entry.path(), &to.join(entry.file_name()), copying)?;
    }
    Ok(())
}

/// A link is copied as one where the system lets us make it; Windows asks a
/// privilege for one to a file, and without it the file is copied.
fn copy_link(from: &Path, to: &Path, copying: &mut Copying) -> std::io::Result<()> {
    copying.making(to);
    // Over whatever is there, as the copy of a file is.
    if to.symlink_metadata().is_ok_and(|there| !there.is_dir()) {
        delete::file(to)?;
    }
    match make_link(from, to) {
        Ok(()) => {
            copying.task.advance(0, || from.file_name().unwrap_or_default().to_string_lossy().into_owned());
            Ok(())
        }
        Err(_) if cfg!(windows) => copy_led_to(from, to, copying),
        Err(refused) => Err(refused),
    }
}

/// Another link to where `from` leads.
fn make_link(from: &Path, to: &Path) -> std::io::Result<()> {
    let target = std::fs::read_link(from)?;
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, to);
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        match from.symlink_metadata()?.file_type().is_symlink_dir() {
            true => junction::copy(from, &target, to),
            false => std::os::windows::fs::symlink_file(target, to),
        }
    }
}

/// What a link leads to, copied in its place. One that leads back to a folder
/// it is in, or that is being copied, would be copied for ever.
fn copy_led_to(from: &Path, to: &Path, copying: &mut Copying) -> std::io::Result<()> {
    let real = crate::disk::real(from).map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", from.display())))?;
    if !real.is_dir() {
        return copy_file(&real, to, copying);
    }
    let under = |path: &Path| path.parent().and_then(|dir| crate::disk::real(dir).ok()).is_some_and(|dir| dir.starts_with(&real));
    if copying.led.contains(&real) || under(from) || under(to) {
        return Err(std::io::Error::other(format!("{}: a link to a folder it is in", from.display())));
    }
    copying.led.push(real.clone());
    let copied = copy_through(&real, to, copying);
    copying.led.pop();
    copied
}

/// One file, reporting the bytes as they land.
///
/// Under [`CHUNK`] it is `std::fs::copy` and one number at the end: the whole
/// file is gone in less time than a frame takes, so a bar that moved inside it
/// would be a bar nobody saw. Past it the same copy is made in chunks — one
/// `io::copy` of a bounded slice each, which keeps the kernel's own
/// file-to-file path (`copy_file_range`, `sendfile`) rather than pulling the
/// bytes through this thread — so that a single enormous file is a bar that
/// moves rather than a window that has stopped.
fn copy_file(from: &Path, to: &Path, copying: &mut Copying) -> std::io::Result<()> {
    /// Eight megabytes: a couple of frames' worth of disk on anything modern,
    /// so a chunk is neither a stutter nor a bar that crawls.
    const CHUNK: u64 = 8 * 1024 * 1024;
    let meta = std::fs::metadata(from)?;
    // Opening a pipe waits for somebody to write to it, forever.
    if !meta.is_file() {
        return Err(std::io::Error::other(format!("{}: not a file", from.display())));
    }
    // What is written over is emptied first, and that would be the only one there is.
    if is_one(from, to) {
        return Err(std::io::Error::other(format!("{} is the same file", to.display())));
    }
    let size = meta.len();
    let name = || from.file_name().unwrap_or_default().to_string_lossy().into_owned();
    copying.making(to);
    if size <= CHUNK {
        std::fs::copy(from, to)?;
        // Made as a clone of the other, which leaves the access list out.
        #[cfg(target_os = "macos")]
        crate::disk::copy_attributes(&std::fs::File::open(from)?, &std::fs::File::open(to)?, libc::COPYFILE_ACL)?;
        copying.task.advance(size, name);
        return Ok(());
    }
    let mut reader = std::fs::File::open(from)?;
    let mut writer = std::fs::File::create(to)?;
    loop {
        let moved = std::io::copy(&mut (&mut reader).take(CHUNK), &mut writer)?;
        if moved == 0 {
            break;
        }
        copying.task.advance(moved, name);
        // One being written over is finished first: its old text is gone.
        if copying.made.last().is_some_and(|made| made == to) {
            copying.go_on()?;
        }
    }
    // `std::fs::copy` carries the permissions over and the chunked path has to
    // as well, or a script copied because it was big would arrive unrunnable.
    #[cfg(not(target_os = "macos"))]
    writer.set_permissions(reader.metadata()?.permissions())?;
    // A Mac's carries the tags, the access list and the dates too.
    #[cfg(target_os = "macos")]
    crate::disk::copy_attributes(&reader, &writer, libc::COPYFILE_METADATA)?;
    Ok(())
}

/// How many bytes are under this path — the denominator of a copy's bar.
///
/// `metadata` per entry and nothing opened, so it costs a stat walk of exactly
/// what is about to be copied. Anything that cannot be measured counts as
/// nothing rather than failing the copy: a total that is a little short is a
/// bar that finishes early, and a copy that refused to start because one entry
/// could not be stat'd would be worse than either.
fn weigh(path: &Path, cancel: &AtomicBool) -> u64 {
    if cancel.load(Ordering::Relaxed) {
        return 0;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries.flatten().map(|entry| weigh(&entry.path(), cancel)).sum()
}

/// Past this a file is data rather than source, and is left out of a search.
/// The answer says how many were.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Matches found between two questions about whether to go on. Not a cap: the
/// walk asks, and keeps going if told to.
const PAUSE_EVERY: usize = 100_000;

/// The generation a search is asking under, as long as its row is there to ask:
/// a walk behind a tab that has closed ends as a superseded one does.
pub type Asked = std::sync::Weak<std::sync::atomic::AtomicU64>;

fn still_asked(asked: &Asked, generation: u64) -> bool {
    asked.upgrade().is_some_and(|asked| asked.load(std::sync::atomic::Ordering::Relaxed) == generation)
}

/// A find in files, as the walk is sent it.
pub struct Search {
    pub roots: Vec<PathBuf>,
    pub query: String,
    pub how: Matching,
    pub separators: String,
    /// The files that do not hold it, rather than the lines that do.
    pub without: bool,
    pub context: usize,
    /// Past which a file or a line is left out.
    pub limits: Option<Limits>,
    pub ignore: Vec<String>,
    pub reach: Reach,
    /// Which files are looked in: [`Included`].
    pub include: String,
    /// These and no others, in this order: what is open in tabs, by the names
    /// `open` has them under.
    pub only: Option<Vec<PathBuf>>,
    /// The open documents under the roots, by path. Searched in place of their
    /// files, so the answer is the text the user has, saved or not — and the
    /// lines written back land where they were found.
    pub open: HashMap<PathBuf, Rope>,
    pub generation: u64,
    pub asked: Asked,
    /// Whether to go on, asked every `PAUSE_EVERY` matches. Closed is no.
    pub resume: Receiver<bool>,
}

/// Every file under the roots that holds the query, with the lines that do,
/// sent in batches as they are found.
fn search(search: Search, actions: Sender<Action>) {
    let Search {
        roots,
        query,
        how,
        separators,
        without,
        context,
        limits,
        ignore,
        reach,
        include,
        only,
        open,
        generation,
        asked,
        resume,
    } = search;
    let send = |files: Vec<FileHits>, left_out: LeftOut, done: bool| {
        actions.send(Action::SearchResults { generation, files, left_out, done }).is_ok()
    };
    let listed = || {
        let calls_off = actions.clone();
        let work = Work::new(format!("Searching for {query}")).stopped_by(move || {
            // Nobody left to tell: the editor is going.
            let _ = calls_off.send(Action::StopFind { generation });
        });
        work.start(&actions)
    };
    if query.is_empty() {
        send(Vec::new(), LeftOut::default(), true);
        return;
    }
    // A pattern that will not compile is refused before the walk is asked
    // for (`AppState::run_find_in_files`); this is the belt to those braces.
    let Ok(pattern) = crate::state::needle::Pattern::new(&query, how, &separators) else {
        send(Vec::new(), LeftOut::default(), true);
        return;
    };
    let mut total = 0usize;
    let mut left_out = LeftOut::default();
    let mut pause_at = PAUSE_EVERY;
    let mut batch: Vec<FileHits> = Vec::new();
    let mut batched = 0usize;
    // Asked between files: the question this is answering has been superseded
    // or called off.
    let current = || still_asked(&asked, generation);
    // Folders the disk would not list.
    let unlisted = std::sync::atomic::AtomicUsize::new(0);

    // The walk names files, a few threads read them, and this one puts the
    // answers back in the order of the walk. The channels are short, so a
    // search waiting to be told to go on holds the disk still too.
    let readers = threads();
    std::thread::scope(|scope| {
        let (named, names) = crossbeam_channel::bounded::<(usize, PathBuf)>(readers * 16);
        let (told, answers) = crossbeam_channel::bounded::<(usize, Looked)>(readers * 16);
        let walker = std::thread::Builder::new().spawn_scoped(scope, {
            let (roots, ignore, include, only, current, unlisted) = (&roots, &ignore, &include, &only, &current, &unlisted);
            move || {
                if let Some(only) = only {
                    // A glob is of the folder searched that a file is in, or of its own.
                    let folder = |path: &'_ PathBuf| roots.iter().find(|root| path.starts_with(root)).cloned().or_else(|| path.parent().map(Path::to_path_buf));
                    let is_included = |path: &&PathBuf| Included::new(include, &folder(path).unwrap_or_default()).is_ok_and(|included| included.has(path));
                    for file in only.iter().filter(is_included).cloned().enumerate() {
                        if !current() || named.send(file).is_err() {
                            return;
                        }
                    }
                    return;
                }
                // Canonical, as the editor names an open file: a hit is linked
                // to the buffer of that name.
                let files = roots.iter().flat_map(|root| {
                    let root = crate::disk::real(root).unwrap_or_else(|_| root.clone());
                    // Refused before the walk is asked for, as a pattern is.
                    // A file picked by itself is matched from its folder.
                    let folder = root.parent().filter(|_| root.is_file()).unwrap_or(&root);
                    let included = Included::new(include, folder).ok();
                    included.into_iter().flat_map(move |included| files_included(&root, ignore, reach, included, |is_read| {
                        if !is_read {
                            unlisted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        // Asked of every entry: none of them may be one of those looked for.
                        current()
                    }))
                });
                let mut once = Once::new(roots.iter().map(|root| crate::disk::real(root).unwrap_or_else(|_| root.clone())));
                // Through a link a file goes by another name, and may be met twice.
                let files = files.map(|path| if reach.links { crate::disk::real(&path).unwrap_or(path) } else { path });
                let files = files.filter(|path| if reach.links { once.met.insert(path.clone()) } else { once.is_new(path) });
                for file in files.enumerate() {
                    if !current() || named.send(file).is_err() {
                        return;
                    }
                }
            }
        });
        let reader = |_| {
            let (names, told) = (names.clone(), told.clone());
            let (pattern, open, current) = (&pattern, &open, &current);
            std::thread::Builder::new().spawn_scoped(scope, move || {
                for (at, path) in names {
                    let look = || match without {
                        true => look_without(&path, open.get(&path), pattern),
                        false => look(&path, open.get(&path), pattern, context, limits),
                    };
                    if !current() || told.send((at, look())).is_err() {
                        return;
                    }
                }
            })
        };
        // Fewer read as well, and one is enough.
        let reading = (0..readers).map(reader).reduce(std::io::Result::or);
        // Only the threads hold their ends now, so each stops with the next.
        drop((names, told));
        if let Err(why) = walker.and(reading.unwrap_or_else(|| Err(std::io::ErrorKind::WouldBlock.into()))) {
            listed().fail(format!("Not searched: {why}"));
            send(Vec::new(), LeftOut::default(), true);
            return;
        }

        let mut task = listed();
        let mut early: std::collections::HashMap<usize, Looked> = Default::default();
        let mut turn = 0;
        let mut said = Instant::now();
        while current() {
            // By count when hits are many, and by time when they are few.
            if batched >= 200 || !batch.is_empty() && said.elapsed() >= SAY_EVERY {
                batched = 0;
                said = Instant::now();
                if !send(std::mem::take(&mut batch), LeftOut::default(), false) {
                    return;
                }
            }
            let looked = match early.remove(&turn) {
                Some(looked) => looked,
                None => match answers.recv() {
                    Ok((at, looked)) if at == turn => looked,
                    Ok((at, looked)) => {
                        early.insert(at, looked);
                        continue;
                    }
                    Err(_) => break,
                },
            };
            turn += 1;
            left_out += looked.left_out;
            task.advance(1, || format!("{turn} files, {total} matches"));
            let Some(hits) = looked.hits else { continue };
            total += hits.matches;
            batched += hits.lines.len().max(1);
            batch.push(hits);
            if total >= pause_at {
                batched = 0;
                if !send(std::mem::take(&mut batch), LeftOut::default(), false)
                    || actions.send(Action::SearchPaused { generation, matches: total }).is_err()
                {
                    return;
                }
                // Waiting for an answer is not work.
                task.withdraw();
                match resume.recv() {
                    Ok(true) => {
                        pause_at = total + PAUSE_EVERY;
                        task = listed();
                    }
                    // Stopped, asked again, or the tab closed: nobody is
                    // waiting for the rest, and Stop has already said so.
                    _ => return listed().finish(Ended::Stopped),
                }
            }
        }
        match current() {
            true => {
                left_out.unread += unlisted.load(std::sync::atomic::Ordering::Relaxed);
                send(batch, left_out, true);
            }
            false => task.finish(Ended::Stopped),
        }
    });
}

/// Every file under `root`, past what `.gitignore` names and the names in
/// `ignore`. A folder named in either is not gone into at all.
pub(super) fn files_under(root: &Path, ignore: &[String]) -> impl Iterator<Item = PathBuf> + use<> {
    files_included(root, ignore, Reach::default(), Included::default(), |_| true)
}

/// The same, only those `included` names, and into no folder it leaves out. `go`
/// hears of every entry whether it was read, and says whether to go on.
fn files_included<G: Fn(bool) -> bool>(root: &Path, ignore: &[String], reach: Reach, included: Included, go: G) -> impl Iterator<Item = PathBuf> + use<G> {
    let included = std::sync::Arc::new(included);
    let entered = included.clone();
    let skip = crate::user::find::Find { ignore: ignore.to_vec(), ..Default::default() };
    // Asked of what is below the folder: where a rule above it leaves all of it
    // out, that folder is what was asked for, and the rules start inside it.
    let parents = !(reach.gitignore && is_left_out_whole(root));
    WalkBuilder::new(root)
        .standard_filters(reach.gitignore)
        .parents(reach.gitignore && parents)
        .require_git(parents)
        .hidden(!reach.hidden)
        .follow_links(reach.links)
        // The disk lists them in an order that says nothing to anybody.
        .sort_by_file_name(|a, b| name_order(&a.to_string_lossy()).cmp(&name_order(&b.to_string_lossy())))
        .filter_entry(move |entry| {
            let folder = entry.file_type().is_some_and(|kind| kind.is_dir());
            !skip.skips(&entry.file_name().to_string_lossy()) && !(folder && entered.leaves_out(entry.path(), true))
        })
        .build()
        .take_while(move |entry| go(entry.is_ok()))
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|kind| kind.is_file()))
        .map(|entry| entry.into_path())
        .filter(move |path| included.has(path))
}

/// Whether the rules above a folder leave out whatever is in it, by any name:
/// `vendor/*` does, where `vendor` only names the folder.
fn is_left_out_whole(folder: &Path) -> bool {
    let inside = folder.join("\u{1}");
    let mut in_repository = true;
    for above in folder.ancestors() {
        let rules = [Some(".ignore"), in_repository.then_some(".gitignore")];
        for rules in rules.into_iter().flatten().map(|name| above.join(name)).filter(|_| above != folder) {
            let (rules, _) = Gitignore::new(rules);
            let said = [false, true].map(|is_folder| rules.matched(&inside, is_folder));
            if said.iter().any(ignore::Match::is_ignore) {
                return true;
            }
            if said.iter().any(ignore::Match::is_whitelist) {
                return false;
            }
        }
        in_repository &= !above.join(".git").exists();
    }
    false
}

/// The files of several folders, each once when one folder is in another.
struct Once {
    /// The folders that are in another, whose files are met twice.
    within: Vec<PathBuf>,
    met: std::collections::HashSet<PathBuf>,
}

impl Once {
    fn new(roots: impl Iterator<Item = PathBuf>) -> Once {
        let roots: Vec<PathBuf> = roots.collect();
        let is_within = |(at, root): &(usize, &PathBuf)| roots.iter().enumerate().any(|(other, outer)| other != *at && root.starts_with(outer));
        let within = roots.iter().enumerate().filter(is_within).map(|(_, root)| root.clone()).collect();
        Once { within, met: Default::default() }
    }

    fn is_new(&mut self, path: &Path) -> bool {
        !self.within.iter().any(|root| path.starts_with(root)) || self.met.insert(path.to_path_buf())
    }
}

/// Which files a search in files looks in: globs with commas between them, each
/// as a line of `.gitignore` would be and `!` before those left out, which win.
#[derive(Debug, Default)]
pub struct Included {
    only: Option<Gitignore>,
    without: Option<Gitignore>,
}

impl Included {
    /// `Err` says which glob cannot be read. A glob with a `/` in it starts at
    /// `folder`, which a whole path may name.
    pub fn new(typed: &str, folder: &Path) -> Result<Included, String> {
        #[cfg(windows)]
        let typed = &typed.replace('\\', "/");
        let from_folder = |glob: &str| -> String {
            if let Some(within) = glob.strip_prefix("./") {
                return format!("/{within}");
            }
            let path = Path::new(glob);
            match path.strip_prefix(folder) {
                _ if !path.is_absolute() || folder == Path::new("") => glob.to_string(),
                Ok(within) if within != Path::new("") => format!("/{}", within.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/")),
                // It is what is searched, or that is inside it.
                _ if folder.starts_with(path) && path.parent().is_some() => "*".to_string(),
                _ => glob.to_string(),
            }
        };
        let of = |globs: &[&str]| -> Result<Option<Gitignore>, String> {
            if globs.is_empty() {
                return Ok(None);
            }
            let mut builder = GitignoreBuilder::new(folder);
            for glob in globs {
                builder.add_line(None, &from_folder(glob)).map_err(|e| e.to_string())?;
            }
            builder.build().map(Some).map_err(|e| e.to_string())
        };
        let globs = split_globs(typed);
        let (without, only): (Vec<&str>, Vec<&str>) = globs.iter().partition(|glob| glob.starts_with('!'));
        let without: Vec<&str> = without.iter().map(|glob| glob[1..].trim()).filter(|glob| !glob.is_empty()).collect();
        Ok(Included { only: of(&only)?, without: of(&without)? })
    }

    fn leaves_out(&self, path: &Path, folder: bool) -> bool {
        self.without.as_ref().is_some_and(|globs| globs.matched_path_or_any_parents(path, folder).is_ignore())
    }

    fn has(&self, path: &Path) -> bool {
        !self.leaves_out(path, false)
            && self.only.as_ref().is_none_or(|globs| globs.matched_path_or_any_parents(path, false).is_ignore())
    }
}

/// What is between the commas, but for those inside `{a,b}`.
fn split_globs(typed: &str) -> Vec<&str> {
    let mut depth = 0usize;
    typed
        .split(move |c| {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            c == ',' && depth == 0
        })
        .map(str::trim)
        .filter(|glob| !glob.is_empty())
        .collect()
}

/// What looking in one file came to.
#[derive(Default)]
struct Looked {
    hits: Option<FileHits>,
    left_out: LeftOut,
}

/// The text of a file that is not open, or what looking in it comes to when it
/// has none to read.
fn read_text(path: &Path) -> Result<String, Looked> {
    let unread = || Looked { hits: None, left_out: LeftOut { unread: 1, ..LeftOut::default() } };
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_FILE_BYTES) {
        return Err(unread());
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        // Deleted since the walk named it: there is nothing to have looked in.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Looked::default()),
        Err(_) => return Err(unread()),
    };
    // A NUL in the first block is a binary, whose "lines" nobody reads.
    let head = &bytes[..bytes.len().min(BINARY_SNIFF)];
    if memchr::memchr(0, head).is_some() && crate::state::encoding::utf16_of(head).is_none() {
        return Err(Looked::default());
    }
    Ok(crate::state::encoding::detect(bytes).0)
}

/// Look for a pattern in one file, or in the buffer it is open in.
///
/// Nearly every file of a project does not have it, so the text is asked as it
/// was read, and a rope is only made of one that does.
fn look(path: &Path, open: Option<&Rope>, pattern: &crate::state::needle::Pattern, context: usize, limits: Option<Limits>) -> Looked {
    if let Some(rope) = open {
        return hits_in(path, rope, pattern, context, limits);
    }
    match read_text(path) {
        Ok(text) if pattern.is_in(&text) => hits_in(path, &Rope::from_str(&text), pattern, context, limits),
        Ok(_) => Looked::default(),
        Err(looked) => looked,
    }
}

/// The other way round: a file that can be read and holds no match, by name.
fn look_without(path: &Path, open: Option<&Rope>, pattern: &crate::state::needle::Pattern) -> Looked {
    let holds_it = match open {
        Some(rope) => !pattern.find_in(rope, 0, rope.len_chars(), 1).is_empty(),
        None => match read_text(path) {
            // What may match is asked again as the lines shown are found.
            Ok(text) => pattern.is_in(&text) && !pattern.find_in(&Rope::from_str(&text), 0, usize::MAX, 1).is_empty(),
            Err(looked) => return looked,
        },
    };
    let hits = (!holds_it).then(|| FileHits { path: path.to_path_buf(), lines: Vec::new(), matches: 0 });
    Looked { hits, left_out: LeftOut::default() }
}

/// The lines of `text` that hold a match, and `context` lines around each. But
/// for those of a minified file and the very long ones, where there are `limits`.
fn hits_in(path: &Path, text: &Rope, pattern: &crate::state::needle::Pattern, context: usize, limits: Option<Limits>) -> Looked {
    let mut at = pattern.in_text(text);
    let mut left_out = LeftOut::default();
    let shown = |line: usize| limits.is_none_or(|limits| !limits.is_long(text.line(line)));
    if let Some(limits) = limits.filter(|_| !at.is_empty()) {
        if limits.is_minified(text) {
            left_out.minified = 1;
            return Looked { hits: None, left_out };
        }
        // Asked once a line, however many matches it holds.
        let mut asked = None;
        let mut is_shown = |line: usize| match asked {
            Some((known, shown)) if known == line => shown,
            _ => {
                let shown = shown(line);
                left_out.long_lines += usize::from(!shown);
                asked = Some((line, shown));
                shown
            }
        };
        at.retain(|place| (place.line..=place.last).all(&mut is_shown));
    }
    if at.is_empty() {
        return Looked { hits: None, left_out };
    }
    // The empty line after a final break is not a line of the file.
    let last = text.len_lines().saturating_sub(1);
    let last = match last > 0 && text.line(last).len_chars() == 0 {
        true => last - 1,
        false => last,
    };
    // The matches come in order, so the lines around them do too, and one
    // cursor keeps two that are close from giving a line twice.
    let mut lines: Vec<found::Line> = Vec::new();
    let mut next = 0;
    let row = |row: usize, col| found::Line { line: row, text: crate::state::needle::row_text(text, row), col };
    let mut matched = at.iter().peekable();
    while let Some(&Place { line, col, last: mut until }) = matched.next() {
        // The first match on a line is where opening the line goes, and one
        // that starts on the last line of another carries it on.
        while let Some(more) = matched.next_if(|more| more.line <= until) {
            until = until.max(more.last);
        }
        lines.extend((line.saturating_sub(context).max(next)..line).filter(|before| shown(*before)).map(|before| row(before, None)));
        lines.push(row(line, Some(col)));
        lines.extend((line + 1..=until).map(|of_the_match| row(of_the_match, None)));
        let following = matched.peek().map_or(usize::MAX, |more| more.line);
        let after = (until + context).min(last).min(following.saturating_sub(1));
        lines.extend((until + 1..=after).filter(|after| shown(*after)).map(|after| row(after, None)));
        next = after.max(until) + 1;
    }
    Looked { hits: Some(FileHits { path: path.to_path_buf(), lines, matches: at.len() }), left_out }
}

/// Which files under `roots` match, one path per answer.
///
/// What is *matched* is the path relative to the root it was found under, and
/// what comes back is the path in full. Two different jobs, on purpose: the
/// folder somebody chose to search is not part of what they are searching for
/// — a query of `src` must not match every file in the world because the
/// project happens to live in `/home/me/src` — while a line in the answer is a
/// file, and a file is where it is.
///
/// Several roots because several rows in the sidebar can be picked, and one
/// walk each rather than one walker over all of them: each entry's name is then
/// relative to the root it came from without having to work out which that was.
/// Directories are not offered: this answers "which file", and a folder is not
/// one.
///
/// **Nothing is capped.** A count that stopped at a ceiling is a count that
/// answers a different question from the one asked, and the answer is a
/// document — the editor draws the lines that are on screen whether there are
/// thirty of them or thirty thousand. What keeps a walk from being long is
/// `find.json`, which is the user saying where not to look.
///
/// Batched, and in walk order. Ranking the fuzzy hits would mean holding the
/// whole answer to sort it, so the first line could not be read until the last
/// file had been looked at; the walk arrives as it is found and the list is in
/// the order the tree is laid out in, which is an order the user already knows.
#[expect(clippy::too_many_arguments, reason = "each is a thing of its own that the caller has in hand")]
fn find_files(
    roots: &[PathBuf],
    query: &str,
    mode: Match,
    case: bool,
    ignore: &[String],
    generation: u64,
    asked: &Asked,
    actions: Sender<Action>,
) {
    let matcher = match Matcher::new(query, mode, case) {
        Some(matcher) => matcher,
        // A pattern that will not compile is caught before the walk is asked
        // for (`AppState::run_find_files`), so this is the belt to that
        // braces: nothing is walked and the shelf is told the run is over.
        None => {
            let _ = actions.send(Action::FilesNamed {
                generation,
                paths: Vec::new(),
                done: true,
            });
            return;
        }
    };
    let calls_off = actions.clone();
    let mut task = Work::new(format!("Finding files named {query}"))
        .stopped_by(move || {
            // Nobody left to tell: the editor is going.
            let _ = calls_off.send(Action::StopFindFiles { generation });
        })
        .start(&actions);
    let mut batch: Vec<String> = Vec::new();
    let mut said = Instant::now();
    let mut once = Once::new(roots.iter().cloned());

    for root in roots {
        for path in files_under(root, ignore) {
            // Between entries, which is where a walk can be stopped without
            // leaving a directory half read: the question has been asked again,
            // or called off. Nothing is sent — the shelf has moved on and would
            // drop it.
            if !still_asked(asked, generation) {
                return task.finish(Ended::Stopped);
            }
            task.advance(0, || path.parent().unwrap_or(&path).to_string_lossy().into_owned());
            if batch.len() >= 200 || !batch.is_empty() && said.elapsed() >= SAY_EVERY {
                said = Instant::now();
                let paths = std::mem::take(&mut batch);
                if actions.send(Action::FilesNamed { generation, paths, done: false }).is_err() {
                    return;
                }
            }
            if !matcher.matches(&slashed(path.strip_prefix(root).unwrap_or(&path))) || !once.is_new(&path) {
                continue;
            }
            batch.push(path.to_string_lossy().into_owned());
        }
    }

    let _ = actions.send(Action::FilesNamed {
        generation,
        paths: batch,
        done: true,
    });
}

/// The query, prepared once for the whole walk.
///
/// Built before the first entry and asked about each one: lowercasing the
/// needle per file, or compiling the pattern per file, would be the walk paying
/// for the query once per entry in the tree.
enum Matcher {
    /// The needle, folded to the case the haystack will be folded to — or left
    /// as written, when the capitals are part of the question.
    Plain { needle: String, case: bool },
    /// Boxed only for its size: a compiled Oniguruma pattern is 384 bytes and
    /// the other two arms are a couple of dozen.
    Regex(Box<syntect::parsing::Regex>),
    /// The query's characters, in order.
    Fuzzy { wanted: Vec<char>, case: bool },
}

impl Matcher {
    /// `None` when there is nothing to match with: an empty query, or a
    /// pattern the engine refuses.
    fn new(query: &str, mode: Match, case: bool) -> Option<Matcher> {
        if query.is_empty() {
            return None;
        }
        let folded = |text: &str| match case {
            true => text.to_string(),
            false => text.to_lowercase(),
        };
        let query = &*composed(query);
        let typed = || folded(&slashed(Path::new(query)));
        Some(match mode {
            Match::Plain => Matcher::Plain { needle: typed(), case },
            Match::Fuzzy => Matcher::Fuzzy { wanted: typed().chars().collect(), case },
            Match::Regex => {
                // `(?i)` is how a pattern says it does not care about
                // capitals, so the box beside the field says it the same way
                // rather than there being a second mechanism for it.
                let pattern = match case {
                    true => query.to_string(),
                    false => format!("(?i){query}"),
                };
                if syntect::parsing::Regex::try_compile(&pattern).is_some() {
                    return None;
                }
                Matcher::Regex(Box::new(syntect::parsing::Regex::new(pattern)))
            }
        })
    }

    fn matches(&self, path: &str) -> bool {
        let path = &*composed(path);
        match self {
            Matcher::Plain { needle, case } => match case {
                true => path.contains(needle.as_str()),
                false => path.to_lowercase().contains(needle.as_str()),
            },
            // `search`, not `is_match`: Oniguruma's is anchored at the
            // beginning, so a pattern naming a piece of the path — which is
            // what somebody types — would match nothing and read as "no such
            // file". `^` is how a pattern says it means the start.
            Matcher::Regex(regex) => regex.search(path, 0, path.len(), None, true),
            // A subsequence: every character of the query, in that order, with
            // anything at all between them. One pass over the path and no
            // allocation beyond the folding each character does for itself.
            Matcher::Fuzzy { wanted, case } => {
                let mut wanted = wanted.iter().copied().peekable();
                let mut step = |c: char| {
                    if wanted.peek() == Some(&c) {
                        wanted.next();
                    }
                };
                match case {
                    true => path.chars().for_each(&mut step),
                    false => path.chars().flat_map(|c| c.to_lowercase()).for_each(&mut step),
                }
                wanted.peek().is_none()
            }
        }
    }
}

/// A file that was not there: never truncates one that is.
fn new_file(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(path)
}

/// Make a file holding what a language server says goes in it.
fn make(path: &Path, edits: &[(crate::workers::lsp::Span, String)], actions: &Sender<Action>) -> Result<(), String> {
    use std::io::Write as _;

    use crate::state::document::{placed, LineEnding};
    let nothing = Rope::new();
    let written = match placed(&nothing, LineEnding::detect(&nothing).unwrap_or_default(), edits) {
        Some(runs) => new_file(path)
            .and_then(|mut file| runs.iter().try_for_each(|(_, _, text)| file.write_all(text.as_bytes())))
            .map_err(|e| e.to_string()),
        None => Err("the server's edits overlap".into()),
    };
    match written {
        Ok(()) => {
            notify_parent(actions, path, Touch::Created);
            let _ = actions.send(Action::PathsCreated(vec![path.to_path_buf()]));
            Ok(())
        }
        Err(why) => refused(actions, path, why),
    }
}

/// Apply edits to a file on disk, in the coordinates a language server writes
/// them in.
///
/// The edits arrive sorted by where they start (`parse_edits`), and two that
/// overlap are a server contradicting itself, which is refused rather than
/// half applied.
///
/// The whole file is read and written, which is what editing a file that is
/// not open means: there is nothing in memory to splice. It is bounded by the
/// files a rename actually touches, and each of them once.
fn splice(path: &Path, edits: &[(crate::workers::lsp::Span, String)], since: Option<SystemTime>, actions: &Sender<Action>) -> Result<(), String> {
    use crate::state::document::{placed, LineEnding, BYTE_ORDER_MARK};
    // How TypeScript asks for one to be made: text at the top of nothing.
    let fresh = edits.iter().all(|(span, _)| *span == crate::workers::lsp::Span::default());
    if fresh && path.symlink_metadata().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return make(path, edits, actions);
    }
    let failed = |why: String| refused(actions, path, why);
    if let Some(since) = since {
        match std::fs::metadata(path).and_then(|meta| meta.modified()) {
            Ok(written) if written > since => return failed("changed since the server read it: left alone".into()),
            Ok(_) => {}
            Err(e) => return failed(e.to_string()),
        }
    }
    let mut text = match std::fs::read_to_string(path) {
        Ok(text) => Rope::from_str(&text),
        Err(e) => return failed(e.to_string()),
    };
    // Not a column of the first line, to a server that read the file itself.
    let marked = text.get_char(0) == Some(BYTE_ORDER_MARK);
    if marked {
        text.remove(..1);
    }
    let ending = LineEnding::detect(&text).unwrap_or_default();
    let Some(runs) = placed(&text, ending, edits) else {
        return failed("the server's edits overlap".into());
    };
    // From the last, so none moves the ones still to come.
    for (from, to, replacement) in runs.iter().rev() {
        text.remove(*from..*to);
        text.insert(*from, replacement);
    }
    if marked && text.get_char(0) != Some(BYTE_ORDER_MARK) {
        text.insert_char(0, BYTE_ORDER_MARK);
    }
    match crate::disk::replace(path, |to| text.write_to(to)) {
        Ok(()) => {
            notify_parent(actions, path, Touch::Changed);
            Ok(())
        }
        Err(e) => failed(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two disks as far as the workers know, and a pipe on the first: reading
    /// one blocks until somebody writes to it, as a share that is gone does.
    #[cfg(unix)]
    struct Mounted {
        dead: PathBuf,
        live: PathBuf,
        pipe: PathBuf,
        fs: FsHandle,
        rx: Receiver<Action>,
    }

    #[cfg(unix)]
    impl Mounted {
        /// `pipe` is where it is, under the disk that is to stop.
        fn new(pipe: &str) -> Mounted {
            let root = crate::testing::temp_path("two-disks");
            std::fs::create_dir_all(&root).unwrap();
            let root = crate::disk::real(&root).unwrap();
            let (dead, live) = (root.join("dead"), root.join("live"));
            let pipe = dead.join(pipe);
            std::fs::create_dir_all(pipe.parent().unwrap()).unwrap();
            std::fs::create_dir_all(&live).unwrap();
            assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
            let table = format!(
                "1 0 8:1 / / rw - ext4 a rw\n2 1 0:1 / {} rw - nfs b rw\n3 1 8:2 / {} rw - ext4 c rw\n",
                dead.display(),
                live.display()
            );
            let (actions, rx) = crossbeam_channel::unbounded();
            let (tree, tree_rx) = crossbeam_channel::unbounded();
            let (io, io_rx) = crossbeam_channel::unbounded();
            let turns = Turns::default();
            let mut trees = Lanes::new("fs-tree", doing_tree, actions.clone(), run_tree, turns.clone());
            let mut ios = Lanes::new("fs-io", doing_io, actions, run_io, turns);
            trees.patience = Duration::from_millis(50);
            ios.patience = Duration::from_millis(50);
            let mounts = table.clone();
            std::thread::spawn(move || route_tree(tree_rx, trees, move || Disks::from_table(&mounts)));
            std::thread::spawn(move || route_io(io_rx, ios, move || Disks::from_table(&table)));
            Mounted { dead, live, pipe, fs: FsHandle { tree, io }, rx }
        }

        /// What comes until `last` does, that included.
        fn until(&self, last: impl Fn(&Action) -> bool) -> Vec<Action> {
            let mut seen = Vec::new();
            loop {
                seen.push(self.rx.recv_timeout(Duration::from_secs(10)).expect("no answer"));
                if last(seen.last().unwrap()) {
                    return seen;
                }
            }
        }

        fn answer(&self) {
            std::fs::write(&self.pipe, "at last").unwrap();
        }
    }

    #[cfg(unix)]
    fn saved(action: &Action, wanted: u64) -> bool {
        matches!(action, Action::FileSaved { save, .. } if *save == wanted)
    }

    /// A disk that does not answer holds the thread that looks at it, and is
    /// listed for as long as it does; one that answers is not.
    #[test]
    fn a_look_that_waits_for_its_disk_is_listed() {
        use crate::state::progress::DELAY;
        let (actions, listed) = crossbeam_channel::unbounded();
        let (looks, begun) = crossbeam_channel::unbounded();
        let lister = std::thread::spawn(move || list_waits(begun, &actions));
        let (answered, is_done) = crossbeam_channel::bounded(0);
        drop(answered);
        looks.send(is_done).unwrap();
        assert!(listed.recv_timeout(DELAY * 2).is_err());

        let (answered, is_done) = crossbeam_channel::bounded(0);
        looks.send(is_done).unwrap();
        assert!(matches!(listed.recv_timeout(PATIENCE), Ok(Action::Task { .. })));
        drop((answered, looks));
        lister.join().unwrap();
        assert!(matches!(listed.try_iter().last(), Some(Action::Task { .. })), "and it is over");
    }

    /// What a save made by mistake goes, and nothing anybody has touched.
    #[test]
    fn only_what_a_save_wrote_is_taken_back() {
        let folder = crate::testing::temp_path("take-back");
        std::fs::create_dir_all(&folder).unwrap();
        let (actions, rx) = crossbeam_channel::unbounded();
        let latin = crate::state::encoding::named("windows-1252");
        assert!(latin.is_some());
        for (name, there, encoding, stays) in [
            ("same", "café\n".as_bytes(), None, false),
            ("latin", b"caf\xe9\n", latin, false),
            ("as long", b"other\n", None, true),
            ("longer", "café\n\n".as_bytes(), None, true),
        ] {
            let path = folder.join(name);
            std::fs::write(&path, there).unwrap();
            put(FsRequest::TakeBack(Stray { path: path.clone(), text: Rope::from_str("café\n"), encoding, folders: Vec::new() }), &actions).unwrap();
            assert_eq!(path.exists(), stays, "{name}");
        }
        #[cfg(unix)]
        {
            let (own, link) = (folder.join("own"), folder.join("link"));
            std::fs::write(&own, "café\n").unwrap();
            std::os::unix::fs::symlink(&own, &link).unwrap();
            put(FsRequest::TakeBack(Stray { path: link.clone(), text: Rope::from_str("café\n"), encoding: None, folders: Vec::new() }), &actions).unwrap();
            assert!(link.exists() && own.exists());
        }
        // One that is gone already is no complaint.
        put(FsRequest::TakeBack(Stray { path: folder.join("gone"), text: Rope::new(), encoding: None, folders: Vec::new() }), &actions).unwrap();
        assert!(!rx.try_iter().any(|action| matches!(action, Action::Error(_))));
    }

    /// What another machine writes on a disk nobody here is told of, so it is
    /// looked at; one of this machine's own is watched.
    #[test]
    fn a_disk_of_another_machine_is_looked_at() {
        fn told(rx: Receiver<FsRequest>, actions: Sender<Action>, _: Load, _: Turn) {
            let mut is_checked = false;
            for request in rx {
                match request {
                    FsRequest::Check => is_checked = true,
                    FsRequest::Watch { dirs, .. } => {
                        // None is of a disk nothing is wanted on any more.
                        if let Some(dir) = dirs.first() {
                            let _ = actions.send(Action::Status(format!("{} {is_checked}", dir.display())));
                        }
                    }
                    _ => {}
                }
            }
        }
        let (actions, rx) = crossbeam_channel::unbounded();
        let (tree, tree_rx) = crossbeam_channel::unbounded();
        let trees = Lanes::new("fs-tree", doing_tree, actions, told, Turns::default());
        let table = "1 0 8:1 / / rw - ext4 a rw\n2 1 0:1 / /far rw - nfs4 b rw\n3 1 0:2 / /farther rw - fuse.sshfs c rw\n";
        std::thread::spawn(move || route_tree(tree_rx, trees, move || Disks::from_table(table)));
        let mut said = Vec::new();
        // A disk is told again only of what is another folder on it.
        for (scope, dir, and) in [
            (WatchScope::Tree, "/near/a", None),
            (WatchScope::Tree, "/far/a", None),
            (WatchScope::Tree, "/farther/a", None),
            (WatchScope::Docs, "/far/b", None),
            (WatchScope::Docs, "/near/b", Some("/far/b")),
            (WatchScope::Docs, "/far/c", Some("/near/b")),
        ] {
            tree.send(FsRequest::Watch { scope, dirs: and.into_iter().chain([dir]).map(PathBuf::from).collect(), files: Vec::new() }).unwrap();
            while said.last().is_none_or(|last: &String| !last.starts_with(dir)) {
                if let Action::Status(line) = rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                    said.push(line);
                }
            }
        }
        assert_eq!(said, ["/near/a false", "/far/a true", "/farther/a true", "/far/b true", "/near/b false", "/far/c true"]);
    }

    /// A save to a disk that answers does not wait for one that does not, which
    /// is named meanwhile; and what waits there is done in its order.
    #[cfg(unix)]
    #[test]
    fn a_disk_that_stops_holds_up_only_itself() {
        let on = Mounted::new("pipe");
        on.fs.locate(0, on.pipe.clone(), 0, 0, String::new());
        on.fs.write_file(1, on.dead.join("behind"), Rope::from_str("1"), None);
        on.fs.write_file(2, on.live.join("beside"), Rope::from_str("2"), None);
        let seen = on.until(|action| saved(action, 2));
        assert!(!seen.iter().any(|action| saved(action, 1)));
        let named = on.dead.display().to_string();
        let said = |action: &Action| matches!(action, Action::Status(said) if said.contains(&named));
        if !seen.iter().any(said) {
            on.until(said);
        }
        on.answer();
        let seen = on.until(|action| saved(action, 1));
        assert!(seen.iter().any(|action| matches!(action, Action::WordLocated { .. })));
        assert!(!seen.iter().any(said), "said twice");
    }

    /// A move to another disk waits for what both were asked before it, what is
    /// asked after it about either end waits for it, and nothing else does.
    #[cfg(unix)]
    #[test]
    fn a_move_between_disks_keeps_its_place_on_both() {
        let on = Mounted::new("pipe");
        let (from, to) = (on.dead.join("file"), on.live.join("file"));
        std::fs::write(&from, "old").unwrap();
        on.fs.locate(0, on.pipe.clone(), 0, 0, String::new());
        on.fs.write_file(1, from.clone(), Rope::from_str("moved"), None);
        on.fs.rename(from.clone(), to.clone());
        on.fs.write_file(2, to.with_extension("not"), Rope::from_str("beside"), None);
        on.until(|action| saved(action, 2));
        assert!(!to.exists(), "moved before the save to it was written");
        // Both ends, once the move is under way.
        on.fs.write_file(3, from.clone(), Rope::from_str("new"), None);
        on.answer();
        on.until(|action| saved(action, 3));
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "moved");
        assert_eq!(std::fs::read_to_string(&from).unwrap(), "new");
        on.fs.write_file(4, to.clone(), Rope::from_str("last"), None);
        on.until(|action| saved(action, 4));
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "last");
    }

    /// Folders of one disk are listed while another's branch cannot be read.
    #[cfg(unix)]
    #[test]
    fn a_folder_is_listed_while_another_disk_does_not_answer() {
        let on = Mounted::new(".git/HEAD");
        on.fs.git_head(on.dead.clone());
        // In its own round, so the branch is what the disk is at.
        on.until(|action| matches!(action, Action::Status(_)));
        on.fs.list_dir(on.dead.clone(), Default::default());
        on.fs.watch(WatchScope::Tree, vec![on.live.clone(), on.dead.clone()], Vec::new());
        on.fs.list_dir(on.live.clone(), Default::default());
        let listed = |action: &Action, wanted: &Path| matches!(action, Action::DirListed { path, .. } if path == wanted);
        let seen = on.until(|action| listed(action, &on.live));
        assert!(!seen.iter().any(|action| listed(action, &on.dead)));
        // Its watch is on: a file made there is news.
        std::fs::write(on.live.join("made"), "").unwrap();
        on.until(|action| matches!(action, Action::FsChanged(paths) if paths.contains(&(on.live.join("made"), Touch::Created))));
        on.answer();
        on.until(|action| listed(action, &on.dead));
    }

    /// The editor's own renames wait for a look at the disk to be over, which
    /// on Windows would have them refused.
    #[test]
    fn a_rename_of_ours_is_never_refused_for_a_look_of_ours() {
        let root = crate::testing::temp_path("own-renames");
        let inside = |name: &str| -> Vec<PathBuf> { (0..40).map(|n| root.join(name).join(n.to_string())).collect() };
        for dir in inside("a") {
            std::fs::create_dir_all(dir).unwrap();
        }
        let (actions, rx) = crossbeam_channel::unbounded();
        let fs = spawn_checked(actions);
        let (mut from, mut to) = ("a", "b");
        for _ in 0..100 {
            fs.watch(WatchScope::Tree, inside(from), Vec::new());
            fs.attend(true);
            fs.rename(root.join(from), root.join(to));
            loop {
                match rx.recv_timeout(Duration::from_secs(10)).expect("no answer") {
                    Action::PathMoved { from: moved, .. } if moved == root.join(from) => break,
                    Action::Error(why) => panic!("{why}"),
                    // Refused, it goes to the thread that waits for other programs.
                    Action::Task { step: crate::state::progress::Step::Started { work, .. }, .. } => {
                        assert!(!work.what.starts_with("Renaming"), "refused at first");
                    }
                    _ => {}
                }
            }
            (from, to) = (to, from);
        }
    }

    /// Nor is one by a program of ours, which does not wait for anybody: it
    /// starts once the look there is has ended, and there is none until it ends.
    #[test]
    fn a_rename_by_a_program_is_never_refused_for_a_look_of_ours() {
        let root = crate::testing::temp_path("program-renames");
        let inside = |name: &str| -> Vec<PathBuf> { (0..40).map(|n| root.join(name).join(n.to_string())).collect() };
        for dir in inside("a") {
            std::fs::create_dir_all(dir).unwrap();
        }
        let (actions, _rx) = crossbeam_channel::unbounded();
        let fs = spawn_checked(actions);
        let (mut from, mut to) = ("a", "b");
        for n in 0..100 {
            fs.watch(WatchScope::Tree, inside(from), Vec::new());
            fs.attend(true);
            let quiet = fs.quiet().wait();
            if let Err(why) = std::fs::rename(root.join(from), root.join(to)) {
                panic!("refused at {n}: {why}");
            }
            drop(quiet);
            (from, to) = (to, from);
        }
    }

    /// A virus scanner has a file open for a moment, which on Windows refuses
    /// the rename of every folder above it for as long.
    #[test]
    fn a_rename_waits_for_another_program_to_let_go() {
        let root = crate::testing::temp_path("held-renames");
        std::fs::create_dir_all(root.join("a/deep")).unwrap();
        std::fs::write(root.join("a/deep/file"), "text").unwrap();
        let hold = |under: &str| std::fs::File::open(root.join(under).join("deep/file")).unwrap();
        let (actions, rx) = crossbeam_channel::unbounded();
        let fs = spawn(actions);
        let renamed = |from: &str, to: &str| {
            fs.rename(root.join(from), root.join(to));
            loop {
                match rx.recv_timeout(Duration::from_secs(10)).expect("no answer") {
                    Action::PathMoved { .. } => return true,
                    Action::Error(_) => return false,
                    _ => {}
                }
            }
        };
        // One that never lets go is said, and nothing has moved.
        if cfg!(windows) {
            let _held = hold("a");
            assert!(!renamed("a", "b"));
            assert!(root.join("a/deep/file").exists() && !root.join("b").exists());
        }
        // The second is there already, by its capitals.
        for (from, to) in [("a", "b"), ("b", "B")] {
            let held = hold(from);
            let scanner = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                drop(held);
            });
            assert!(renamed(from, to), "{from} to {to}");
            scanner.join().unwrap();
        }
        let names: Vec<_> = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["B"]);
        assert_eq!(std::fs::read_to_string(root.join("B/deep/file")).unwrap(), "text");
    }

    /// Slow for as long as nobody is in a window, on a disk that is first asked
    /// about meanwhile as well, and at once when somebody is back.
    #[test]
    fn coming_back_to_the_window_looks_at_the_disk() {
        let root = crate::testing::temp_path("came-back");
        std::fs::create_dir_all(&root).unwrap();
        let (actions, rx) = crossbeam_channel::unbounded();
        let fs = spawn_checked(actions);
        fs.attend(false);
        fs.watch(WatchScope::Tree, vec![root.clone()], Vec::new());
        fs.list_dir(root.clone(), Default::default());
        while !matches!(rx.recv_timeout(Duration::from_secs(10)).unwrap(), Action::DirListed { .. }) {}
        // Whether the file was heard of in this long.
        let heard = |wait: Duration| {
            let deadline = Instant::now() + wait;
            std::iter::from_fn(|| rx.recv_deadline(deadline).ok())
                .any(|action| matches!(action, Action::FsChanged(paths) if paths == [(root.join("new"), Touch::Created)]))
        };
        std::fs::write(root.join("new"), "").unwrap();
        assert!(!heard(Duration::from_millis(1500)), "looked with nobody here");
        fs.attend(true);
        assert!(heard(Duration::from_secs(2)));
    }

    /// What a server moves replaces nothing, in a folder merged into another
    /// neither; what the user moves does, having been asked.
    #[test]
    fn a_move_nobody_saw_replaces_nothing() {
        let root = crate::testing::temp_path("move-over");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        for file in ["one", "two", "a/in", "b/in"] {
            std::fs::write(root.join(file), file).unwrap();
        }
        let (actions, rx) = crossbeam_channel::unbounded();
        let fs = spawn(actions);
        let ended = || loop {
            match rx.recv_timeout(Duration::from_secs(10)).expect("no answer") {
                Action::PathMoved { .. } => return true,
                Action::Error(why) => {
                    assert!(why.contains("there already"), "{why}");
                    return false;
                }
                _ => {}
            }
        };
        for (from, to) in [("one", "two"), ("a", "b")] {
            fs.rename_to_new(root.join(from), root.join(to));
            assert!(!ended());
        }
        for file in ["one", "two", "a/in", "b/in"] {
            assert_eq!(std::fs::read_to_string(root.join(file)).unwrap(), file);
        }
        fs.rename_to_new(root.join("one"), root.join("three"));
        assert!(ended());
        fs.rename(root.join("three"), root.join("two"));
        assert!(ended());
        assert_eq!(std::fs::read_to_string(root.join("two")).unwrap(), "one");
    }

    #[test]
    fn a_folder_is_not_merged_into_itself_under_another_name() {
        let root = crate::testing::temp_path("same-place");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        assert!(is_one(&root.join("a"), &root.join("a/b/..")));
        assert!(!is_one(&root.join("a"), &root.join("a/b")));
        assert!(!is_one(&root.join("none"), &root.join("none")));
        #[cfg(windows)]
        assert!(is_one(&root.join("a"), &root.join("A")));
    }

    #[test]
    fn a_file_is_found_however_its_accents_are_written() {
        let (one, two) = ("caf\u{e9}/n\u{ef}", "cafe\u{301}/ni\u{308}");
        for (query, path) in [(one, two), (two, one)] {
            for mode in [Match::Plain, Match::Regex, Match::Fuzzy] {
                assert!(Matcher::new(query, mode, true).unwrap().matches(path), "{}", query.escape_unicode());
            }
        }
    }

    /// What is found is asked about with either slash, folders included.
    #[test]
    fn a_file_is_found_by_the_folder_it_is_in() {
        let root = crate::testing::temp_path("find-in-folder");
        std::fs::create_dir_all(root.join("src/deep")).unwrap();
        std::fs::write(root.join("src/deep/one.rs"), "").unwrap();
        for (query, mode) in [("src/deep", Match::Plain), ("^src/deep/", Match::Regex), ("s/d/one", Match::Fuzzy)] {
            let (actions, said) = crossbeam_channel::unbounded();
            let generation = Arc::new(std::sync::atomic::AtomicU64::new(1));
            find_files(std::slice::from_ref(&root), query, mode, false, &[], 1, &Arc::downgrade(&generation), actions);
            let found: Vec<String> = said
                .try_iter()
                .filter_map(|action| match action {
                    Action::FilesNamed { paths, .. } => Some(paths),
                    _ => None,
                })
                .flatten()
                .collect();
            assert_eq!(found, [root.join("src").join("deep").join("one.rs").to_string_lossy()], "{query}");
        }
    }

    #[test]
    fn what_happens_in_a_renamed_folder_is_said_of_its_new_name() {
        let path = Path::new;
        let moves = [(path("/p/a"), path("/p/z")), (path("/p/z/in"), path("/p/z/out"))];
        assert_eq!(after(path("/p/a/one"), &moves), path("/p/z/one"));
        assert_eq!(after(path("/p/a/in/one"), &moves), path("/p/z/out/one"));
        // Itself it is what the move says of it, and by then may be another.
        assert_eq!(after(path("/p/a"), &moves), path("/p/a"));
        assert_eq!(after(path("/p/ab/one"), &moves), path("/p/ab/one"));
        assert_eq!(after(path("/p/a/one"), &[]), path("/p/a/one"));
    }

    /// A walk whose question has been asked again stops, and says nothing.
    ///
    /// Dropping its answers by generation is the safety net; this is the point
    /// of the thing — a query retyped over a large tree must not leave the
    /// first walk reading every directory in it to produce a list nobody will
    /// look at.
    #[test]
    fn a_walk_stops_when_the_question_has_been_asked_again() {
        use std::sync::atomic::AtomicU64;
        let root = crate::testing::temp_root().join(format!("te-find-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(root.join("deep")).unwrap();
        for name in ["one.rs", "two.rs", "deep/three.rs"] {
            std::fs::write(root.join(name), "x").unwrap();
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let asked = Arc::new(AtomicU64::new(7));

        // Asking the question that is current: the answer comes back, in full
        // paths, and matched against what is *under* the root — the folder
        // being searched is not part of what is searched for.
        let roots = [root.clone()];
        find_files(&roots, "rs", Match::Plain, false, &[], 7, &Arc::downgrade(&asked), tx.clone());
        let mut found: Vec<String> = Vec::new();
        while let Some(Action::FilesNamed { paths, done, .. }) = said(&rx, Duration::ZERO) {
            found.extend(paths);
            if done {
                break;
            }
        }
        found.sort();
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found.iter().all(|p| p.starts_with(&*root.to_string_lossy())), "{found:?}");

        // And one that has been superseded: not a word, not even the "done"
        // that would tell the shelf a walk had finished.
        asked.store(9, std::sync::atomic::Ordering::Relaxed);
        find_files(&roots, "rs", Match::Plain, false, &[], 7, &Arc::downgrade(&asked), tx.clone());
        assert!(said(&rx, Duration::ZERO).is_none(), "a superseded walk answered anyway");

        // And a name the user said to walk past is walked past — the folder
        // with it, so nothing inside is read either.
        find_files(
            &roots,
            "rs",
            Match::Plain,
            false,
            &["deep".to_string()],
            9,
            &Arc::downgrade(&asked),
            tx,
        );
        let mut left: Vec<String> = Vec::new();
        while let Some(Action::FilesNamed { paths, done, .. }) = said(&rx, Duration::ZERO) {
            left.extend(paths);
            if done {
                break;
            }
        }
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(!left.iter().any(|p| p.contains("three.rs")), "{left:?}");
        let _ = delete::dir_all(&root);
    }

    /// What each mode says about a path. The three are one question asked
    /// three ways, and the difference between them is the whole feature:
    /// plain is what is in the name, fuzzy is what is in it *in order*, and
    /// regex is exactly what was written.
    #[test]
    fn the_three_ways_of_matching_a_path() {
        let path = "src/state/shelf.rs";
        let matches = |query: &str, mode: Match| {
            Matcher::new(query, mode, false).is_some_and(|m| m.matches(path))
        };
        let exactly = |query: &str, mode: Match| {
            Matcher::new(query, mode, true).is_some_and(|m| m.matches(path))
        };

        // Plain is a substring of the whole relative path, so a folder is part
        // of what can be typed — and it ignores case, because a name half
        // remembered is remembered without its capitals.
        assert!(matches("shelf", Match::Plain));
        assert!(matches("SHELF", Match::Plain));
        assert!(matches("state/shelf", Match::Plain));
        assert!(!matches("shelfx", Match::Plain));
        // Not a regex here: what was typed is what is looked for.
        assert!(!matches("s.*f", Match::Plain));

        // Fuzzy is those characters in that order with anything between.
        assert!(matches("sshelf", Match::Fuzzy));
        assert!(matches("ssrs", Match::Fuzzy));
        assert!(!matches("flehs", Match::Fuzzy), "order is the whole of fuzzy");

        assert!(matches("sh.lf", Match::Regex));
        assert!(matches("^src/", Match::Regex));
        assert!(!matches("^shelf", Match::Regex));
        // A pattern the engine refuses is no matcher at all — nothing is
        // walked rather than everything matching or nothing does.
        assert!(Matcher::new("(unclosed", Match::Regex, false).is_none());
        // As it is typed there, whichever way the slash goes.
        #[cfg(windows)]
        assert!(matches(r"state\shelf", Match::Plain) && matches(r"src\shelf", Match::Fuzzy));
        // And an empty query is not "everything": there is nothing to answer.
        assert!(Matcher::new("", Match::Plain, false).is_none());

        // With the capitals asked for, they are part of the question — in all
        // three, the regex included, which says it the way a regex says it.
        assert!(!exactly("SHELF", Match::Plain));
        assert!(exactly("shelf", Match::Plain));
        assert!(!exactly("SHELF", Match::Fuzzy));
        assert!(!exactly("SH.LF", Match::Regex));
        assert!(matches("SH.LF", Match::Regex));
    }

    /// The next reply that is about a file, or nothing within the time given.
    ///
    /// `Workers::new` starts every worker, not just this one, and they all
    /// answer on the one channel: the highlighter announces its syntax set as
    /// soon as it has parsed the two hundred definitions it ships with, so
    /// whether that arrives inside the window a test is watching is a race with
    /// how busy the machine is — which is why these tests failed run alone and
    /// passed under a full test run. A test about the fs worker waits for the
    /// fs worker, and drains the rest.
    fn about_a_file(
        rx: &crossbeam_channel::Receiver<Action>,
        within: std::time::Duration,
    ) -> Option<Action> {
        let deadline = std::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return None;
            }
            match rx.recv_timeout(left) {
                Ok(action) => {
                    if matches!(
                        action,
                        Action::Error(_)
                            | Action::FileLoaded { .. }
                            | Action::FileReloaded { .. }
                            | Action::FileDiffers { .. }
                            | Action::FileFailed { .. }
                            | Action::FileIsBinary { .. }
                            | Action::FileMark { .. }
                            | Action::FileSaved { .. }
                            | Action::SaveFailed { .. }
                    ) {
                        return Some(action);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    /// Twenty notifications about one file are not twenty reads answered.
    ///
    /// A build writing its output every second, an archive unpacking over a
    /// file, a generator run in a loop: each notification asks for a re-read,
    /// and every answer but the last describes a version of the file that was
    /// already gone. They collapse onto the one read that says what the file
    /// holds now. All of them asked before anything is read, here: one more is
    /// answered for a read already under way when others arrive.
    #[test]
    fn a_burst_of_re_reads_of_one_file_collapses_onto_the_last() {
        use std::time::Duration;
        let root = crate::testing::temp_root().join(format!("te-burst-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("built.txt");
        std::fs::write(&path, "the last word\n").unwrap();

        let (actions, rx) = crossbeam_channel::unbounded();
        let (io, io_rx) = crossbeam_channel::unbounded();
        let fs = FsHandle { tree: io.clone(), io };
        for _ in 0..20 {
            fs.reload_file(path.clone(), false, None, None, None);
        }
        // The queue of one disk, with no router handing them over one by one
        // while it reads.
        std::thread::spawn(move || run_io(io_rx, actions, Load::default(), Turn::default()));

        let mut answers: Vec<String> = Vec::new();
        while let Some(action) = about_a_file(&rx, Duration::from_millis(400)) {
            if let Action::FileReloaded { text, .. } = action {
                answers.push(text.to_string());
            }
        }
        assert_eq!(answers.len(), 1, "twenty events about one file");
        // And the answer that did come is about the file as it is now: the
        // request nothing follows is never the one dropped.
        assert_eq!(answers.last().map(String::as_str), Some("the last word\n"));

        let _ = delete::dir_all(&root);
    }

    /// A server's edits to a file nobody has open: past the end of a line is
    /// its end, past the last line is the end of the file, and what goes in
    /// ends its lines as the file does.
    #[test]
    fn a_servers_edits_reach_the_ends_of_a_file_on_disk() {
        use crate::workers::lsp::Span;
        let path = crate::testing::temp_root().join(format!("te-splice-{}.txt", std::process::id()));
        std::fs::write(&path, "one\r\ntwo\r\nlast").unwrap();
        let (actions, rx) = crossbeam_channel::unbounded();
        let span = |line, character, end_line, end_character| Span { line, character, end_line, end_character };
        let edits = [
            (span(0, 3, 0, 3), "\nand".to_string()),
            (span(1, 0, 1, 99), "2".to_string()),
            (span(2, 0, 3, 0), "end\n".to_string()),
        ];
        splice(&path, &edits, None, &actions).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\r\nand\r\n2\r\nend\r\n");
        assert!(!rx.try_iter().any(|action| matches!(action, Action::Error(_))));
        let twice = [(span(0, 0, 0, 2), String::new()), (span(0, 1, 0, 3), String::new())];
        splice(&path, &twice, None, &actions).unwrap_err();
        assert!(rx.try_iter().any(|action| matches!(action, Action::Error(_))), "refused, and said");
        // Written since the runs were worked out, it is left alone.
        let was = std::fs::read(&path).unwrap();
        splice(&path, &edits, Some(SystemTime::UNIX_EPOCH), &actions).unwrap_err();
        assert_eq!(std::fs::read(&path).unwrap(), was);
        assert!(rx.try_iter().any(|action| matches!(action, Action::Error(_))), "refused, and said");
        // A byte order mark is no column of the first line, and stays first.
        std::fs::write(&path, "\u{feff}use a;\n").unwrap();
        let edits = [(span(0, 0, 0, 0), "use b;\n".to_string()), (span(0, 4, 0, 5), "c".to_string())];
        splice(&path, &edits, None, &actions).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\u{feff}use b;\nuse c;\n");
        let _ = delete::file(&path);
    }

    /// A file a server wants made holds what it says, and is never one that is
    /// there already.
    #[test]
    fn a_file_a_server_wants_is_made_with_what_goes_in_it() {
        let folder = crate::testing::temp_path("te-make");
        let path = folder.join("new/moved.ts");
        let (actions, rx) = crossbeam_channel::unbounded();
        let edits = |text: &str| [(crate::workers::lsp::Span::default(), text.to_string())];
        make(&path, &edits("export const a = 1;\n"), &actions).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "export const a = 1;\n");
        assert!(rx.try_iter().any(|action| matches!(action, Action::PathsCreated(_))));
        // Said as an edit to a file that is not there; any other edit to one is
        // about a file that has gone.
        let second = folder.join("second.ts");
        splice(&second, &edits("let b;\n"), Some(SystemTime::now()), &actions).unwrap();
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "let b;\n");
        let span = crate::workers::lsp::Span { line: 3, character: 0, end_line: 3, end_character: 4 };
        splice(&folder.join("gone.ts"), &[(span, "x".into())], None, &actions).unwrap_err();
        assert!(!folder.join("gone.ts").exists());
        assert!(rx.try_iter().any(|action| matches!(action, Action::Error(_))), "refused, and said");
        make(&path, &edits("other"), &actions).unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "export const a = 1;\n");
        assert!(rx.try_iter().any(|action| matches!(action, Action::Error(_))), "refused, and said");
        let _ = delete::dir_all(&folder);
    }

    /// A read that came from a notification and finds nothing says nothing; one
    /// a person asked for says what went wrong.
    ///
    /// Deleting a file is not an error, and the folder it was in reports it
    /// like any other change — the row goes, the buffer keeps what it has. A
    /// revert is the other way round: somebody is waiting for an answer.
    /// Each time it is read there is one more part of it.
    #[test]
    fn a_file_written_in_parts_is_read_once_it_is_whole() {
        use std::io::Write;
        let path = crate::testing::temp_path("in-parts.log");
        std::fs::write(&path, "").unwrap();
        let parts = std::cell::RefCell::new(["one\n", "two\n", "three\n", "four\n"].iter());
        let read = || {
            let found = read_file(&path, false, None);
            if let Some(part) = parts.borrow_mut().next() {
                std::fs::OpenOptions::new().append(true).open(&path)?.write_all(part.as_bytes())?;
            }
            found
        };
        let whole = "one\ntwo\nthree\nfour\n";
        let found = read_written(&path, whole.len(), read).unwrap().unwrap();
        assert_eq!(found.rope, whole);
        // One that stays short is what it says.
        std::fs::write(&path, "one\n").unwrap();
        let found = read_written(&path, whole.len(), || read_file(&path, false, None)).unwrap().unwrap();
        assert_eq!(found.rope, "one\n");
    }

    #[test]
    fn a_file_that_is_gone_is_only_reported_to_whoever_asked() {
        use std::time::Duration;
        let root = crate::testing::temp_path("te-gone");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("deleted.txt");

        let (workers, rx) = crate::workers::Workers::new();
        workers.fs.reload_file(path.clone(), false, None, None, Some(1));
        assert!(
            about_a_file(&rx, Duration::from_millis(250)).is_none(),
            "a file the user deleted was reported as an error"
        );
        // And with nothing known about it either: what makes it quiet is that
        // nobody was waiting, not what we happened to know.
        workers.fs.reload_file(path.clone(), false, None, None, None);
        assert!(about_a_file(&rx, Duration::from_millis(250)).is_none());

        workers.fs.revert_file(path, false, None, None);
        assert!(
            matches!(about_a_file(&rx, Duration::from_secs(5)), Some(Action::Error(_))),
            "a revert of a file that is not there said nothing"
        );

        let _ = delete::dir_all(&root);
    }

    /// A folder the sidebar stops showing stops letting its contents through.
    ///
    /// The set the watcher filters against is rebuilt whenever a scope changes
    /// its mind, so collapsing a folder is the same act as dropping its watch:
    /// what is on screen decides, at every moment.
    #[test]
    fn what_gets_through_follows_what_the_scopes_still_want() {
        let dir = |s: &str| PathBuf::from(s);
        let mut watches = Watches::default();
        watches.declare(WatchScope::Tree, vec![dir("/p"), dir("/p/src")], Vec::new());
        assert!(watches.interest().wants(&dir("/p/src/main.rs")));

        // `/p/src` is collapsed. Nothing here has anything in it open, so its
        // contents stop mattering — and the watch on it goes too.
        watches.declare(WatchScope::Tree, vec![dir("/p")], Vec::new());
        assert!(!watches.interest().wants(&dir("/p/src/main.rs")));
        assert!(watches.interest().wants(&dir("/p/src")), "the row for it is still drawn");

        // A file opened inside it puts that one file back, and nothing else.
        watches.declare(
            WatchScope::Docs,
            vec![dir("/p/src")],
            vec![dir("/p/src/main.rs")],
        );
        assert!(watches.interest().wants(&dir("/p/src/main.rs")));
        assert!(!watches.interest().wants(&dir("/p/src/other.rs")));
    }

    /// Only a re-read is ever coalesced away. A write, a rename, a delete is
    /// something the user asked for once, and two of them are two things that
    /// have to happen — dropping one because another request names the same
    /// path would lose work.
    #[test]
    fn only_a_re_read_is_ever_dropped() {
        let path = PathBuf::from("/p/a.rs");
        let follows = |req: FsRequest| req.follows().is_some();
        assert!(follows(FsRequest::ReloadFile {
            path: path.clone(),
            binary: false,
            encoding: None,
            was: None,
            known: None,
            asked: false,
        }));
        assert!(follows(FsRequest::CheckFile {
            path: path.clone(),
            binary: false,
            encoding: None,
            known: None,
        }));
        // Opening a file is not a re-read of it: its answer *is* the tab.
        assert!(!follows(FsRequest::ReadFile { path: path.clone(), binary: false, wanted: None, config: false }));
        assert!(!follows(FsRequest::WriteFile { save: 1, path: path.clone(), text: Rope::from_str("x"), encoding: None }));
        assert!(!follows(FsRequest::Create { path: path.clone(), dir: false }));
        assert!(!follows(FsRequest::Remove {
            paths: vec![path.clone()],
            permanent: false,
        }));
        assert!(!follows(FsRequest::Rename { from: path.clone(), to: path, replaces: true }));
    }

    /// A re-read that finds the same text says nothing at all.
    ///
    /// This is where a notification stops being a change. The watcher can
    /// collapse a burst but not two writes a second apart, and it cannot know
    /// whether a write changed anything — only the bytes say that, and they
    /// are here. Answering silence keeps the UI thread from building a rope
    /// out of a copy of what it already has, and keeps a buffer's history from
    /// being thrown away by a program saving in the background.
    #[test]
    fn a_re_read_that_finds_the_same_text_answers_with_silence() {
        use std::time::Duration;
        let root = crate::testing::temp_root().join(format!("te-mark-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("notes.txt");
        std::fs::write(&path, "hello\n").unwrap();

        let (workers, rx) = crate::workers::Workers::new();
        let next = |rx: &crossbeam_channel::Receiver<Action>| -> Option<Action> {
            about_a_file(rx, Duration::from_secs(5))
        };

        // Nothing known about it yet: whatever it holds is news.
        workers.fs.reload_file(path.clone(), false, None, None, None);
        let Some(Action::FileReloaded { text, disk, .. }) = next(&rx) else {
            panic!("the first read was not answered");
        };
        assert_eq!(text, "hello\n");
        let known = disk.expect("the worker marks what it read");

        // Written again with the same contents — a formatter with nothing to
        // do, a program that saves twice, another process holding what we
        // hold. The file is read, and that is where it stops.
        std::fs::write(&path, "hello\n").unwrap();
        workers.fs.reload_file(path.clone(), false, None, None, Some(known));
        assert!(
            about_a_file(&rx, Duration::from_millis(250)).is_none(),
            "a file that did not change woke the editor up"
        );

        // A real change still arrives, and brings the new mark with it.
        std::fs::write(&path, "goodbye\n").unwrap();
        workers.fs.reload_file(path.clone(), false, None, None, Some(known));
        let Some(Action::FileReloaded { text, disk, .. }) = next(&rx) else {
            panic!("a changed file was not delivered");
        };
        assert_eq!(text, "goodbye\n");
        assert_ne!(disk, Some(known));

        // And a revert asks without knowing anything, so it is always answered.
        workers.fs.reload_file(path, false, None, None, None);
        assert!(
            matches!(next(&rx), Some(Action::FileReloaded { .. })),
            "a revert has to be answered whatever the file holds"
        );

        let _ = delete::dir_all(&root);
    }

    /// A file asked for in an encoding is read in it, NULs and all, and written
    /// back in it; a character the encoding lacks fails the save untouched.
    #[test]
    fn a_file_is_read_and_written_in_its_encoding() {
        let root = crate::testing::temp_root().join(format!("te-enc-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let latin = root.join("latin.txt");
        std::fs::write(&latin, b"caf\xe9\n").unwrap();
        let read = read_file(&latin, false, Some(encoding_rs::WINDOWS_1252.into())).unwrap().unwrap();
        assert_eq!(read.rope.to_string(), "café\n");
        let wide = root.join("wide.txt");
        std::fs::write(&wide, crate::state::encoding::encode("é\n", encoding_rs::UTF_16LE.into()).unwrap()).unwrap();
        assert_eq!(read_file(&wide, false, Some(encoding_rs::UTF_16LE.into())).unwrap().unwrap().rope.to_string(), "é\n");

        let (workers, rx) = crate::workers::Workers::new();
        workers.fs.write_file(1, latin.clone(), Rope::from_str("crème\n"), Some(encoding_rs::WINDOWS_1252.into()));
        let saved = about_a_file(&rx, Duration::from_secs(5)).unwrap();
        assert!(matches!(saved, Action::FileSaved { .. }), "the save did not land");
        assert_eq!(std::fs::read(&latin).unwrap(), b"cr\xe8me\n");
        workers.fs.write_file(2, latin.clone(), Rope::from_str("→\n"), Some(encoding_rs::WINDOWS_1252.into()));
        let failed = about_a_file(&rx, Duration::from_secs(5)).unwrap();
        assert!(matches!(failed, Action::SaveFailed { .. }), "a character it lacks was written");
        assert_eq!(std::fs::read(&latin).unwrap(), b"cr\xe8me\n", "the file is untouched");

        let _ = delete::dir_all(&root);
    }

    /// A binary has no text in it, and saying so is what sends it to the
    /// desktop instead of into a tab of replacement characters. Text that is
    /// merely not UTF-8 is still text and still opens.
    #[test]
    fn a_binary_comes_back_as_no_text_at_all() {
        let root = crate::testing::temp_root().join(format!("te-bin-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("image.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
        std::fs::write(root.join("notes.txt"), "hello\n").unwrap();
        // Latin-1: bytes no UTF-8 decoder likes, and not one of them a NUL.
        std::fs::write(root.join("latin.txt"), b"caf\xe9 cr\xe8me\n").unwrap();
        assert_eq!(read_file(&root.join("image.png"), false, None).unwrap(), None);
        assert_eq!(
            read_file(&root.join("notes.txt"), false, None).unwrap().map(|t| t.rope.to_string()),
            Some("hello\n".to_string())
        );
        assert!(read_file(&root.join("latin.txt"), false, None)
            .unwrap()
            .is_some_and(|t| t.rope == "café crème\n" && t.found.is_some()));
        // Asked for anyway — `binary_files: "open"` — there is no such thing
        // as a file this cannot hand back, only one not worth looking at.
        assert!(read_file(&root.join("image.png"), true, None)
            .unwrap()
            .is_some_and(|t| t.rope.to_string().contains("PNG")));
        let _ = delete::dir_all(&root);
    }

    /// A file longer than the header the binary sniff reads comes back whole.
    ///
    /// The read is in two pieces now — the first 8 KB, to answer "is this a
    /// binary", and then the rope built off the header *and* the rest of the
    /// file behind it. Every other test here is of a file that fits in the
    /// header, so a mistake in how the two are joined — the header dropped,
    /// read twice, or the file rewound — would not show in any of them. This
    /// is the one that would: a megabyte of text with something identifiable
    /// on both sides of the seam, compared byte for byte.
    #[test]
    fn a_file_longer_than_the_binary_sniff_comes_back_whole() {
        let root = crate::testing::temp_root().join(format!("te-long-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("long.txt");
        // Every line numbered, so where a seam went wrong is readable, and
        // multibyte characters straddling the header boundary — the other way
        // two reads of one file can disagree.
        let text: String = (0..40_000)
            .map(|n| format!("{n}: naïve — {}\n", "æ".repeat(n % 7)))
            .collect();
        assert!(text.len() > BINARY_SNIFF * 4, "the fixture is not long enough");
        std::fs::write(&path, &text).unwrap();

        let rope = read_file(&path, false, None).unwrap().expect("it is text").rope;
        assert_eq!(rope.len_bytes(), text.len(), "a different number of bytes came back");
        // Compared against the rope rather than a string made out of it: this
        // fixture is a megabyte, and `to_string` would build a second copy of
        // it to answer a question ropey answers chunk by chunk.
        assert!(rope == text, "the text is not what is on disk");

        // And the same file written back out of the rope is the same file: the
        // write walks the chunks rather than making a string of it.
        let out = root.join("copy.txt");
        write_rope(&out, &rope).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), text.as_bytes());
        assert_eq!(mark_rope(&rope), mark(&text), "the two marks disagree");

        let _ = delete::dir_all(&root);
    }

    /// A file long enough for several threads comes back whole, wherever its
    /// parts are cut, and its mark is the text's, however the rope is chopped.
    #[test]
    fn a_long_file_read_in_parts_comes_back_whole() {
        let path = crate::testing::temp_path("in-parts.txt");
        let long = PART_BYTES as usize * 3;
        for line in ["\r\n", "\n", "\u{1f600}\r\n\u{e9}", "x\u{20ac}yz\r"] {
            let text = line.repeat(long / line.len());
            std::fs::write(&path, &text).unwrap();
            let rope = read_file(&path, false, None).unwrap().expect("it is text").rope;
            assert!(rope == text, "{line:?} is not what is on disk");
            assert_eq!(rope.len_lines(), Rope::from_str(&text).len_lines(), "{line:?}");
            let mut chopped = Rope::new();
            for from in (0..text.len()).step_by(700_001) {
                let at = |n: usize| rope.char_to_byte(rope.byte_to_char(n.min(text.len())));
                chopped.append(Rope::from_str(&text[at(from)..at(from + 700_001)]));
            }
            assert_eq!(mark_rope(&chopped), mark_rope(&rope));
            chopped.insert(chopped.len_chars() - 1, "!");
            assert_ne!(mark_rope(&chopped), mark_rope(&rope));
        }
        // Not UTF-8 near its end, so in a part that is not the first.
        let mut bytes = vec![b'a'; long];
        bytes[long - 10] = 0xE9;
        std::fs::write(&path, &bytes).unwrap();
        let read = read_file(&path, false, None).unwrap().expect("it is text");
        assert!(read.found.is_some() && read.rope.len_chars() == long);
        delete::file(&path).unwrap();
    }

    /// The branch is read out of the repository, from wherever in it the file
    /// happens to be: up the path to the `.git` above it, and the file a
    /// worktree leaves there instead of a directory is followed.
    #[test]
    fn the_branch_is_read_from_whatever_repository_is_above_the_file() {
        let root = crate::testing::temp_root().join(format!("te-git-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        let deep = root.join("repo/src/ui");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(root.join("repo/.git")).unwrap();
        std::fs::write(root.join("repo/.git/HEAD"), "ref: refs/heads/master\n").unwrap();
        assert_eq!(git_branch(&deep).as_deref(), Some("master"));
        // A branch name with slashes in it keeps all of them.
        std::fs::write(root.join("repo/.git/HEAD"), "ref: refs/heads/fix/tabs\n").unwrap();
        assert_eq!(git_branch(&deep).as_deref(), Some("fix/tabs"));
        // Detached: a hash, shown the way git shows it.
        std::fs::write(
            root.join("repo/.git/HEAD"),
            "9fceb02d0ae598e95dc970b74767f19372d61af8\n",
        )
        .unwrap();
        assert_eq!(git_branch(&deep).as_deref(), Some("9fceb02"));

        // A worktree keeps a file naming the real directory, and its own HEAD
        // is the branch that worktree is on.
        let tree = root.join("work");
        std::fs::create_dir_all(tree.join("src")).unwrap();
        let real = root.join("repo/.git/worktrees/work");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("HEAD"), "ref: refs/heads/feature\n").unwrap();
        std::fs::write(
            tree.join(".git"),
            format!("gitdir: {}\n", real.display()),
        )
        .unwrap();
        assert_eq!(git_branch(&tree.join("src")).as_deref(), Some("feature"));

        // References in tables: `HEAD` is a placeholder there, and the branch
        // is git's to say. A git that cannot make one has none to be read.
        let tables = root.join("tables");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(&root).output();
            out.is_ok_and(|out| out.status.success())
        };
        if git(&["init", "-q", "--ref-format=reftable", "-b", "fix/tabs", "tables"]) {
            assert_eq!(git_branch(&tables).as_deref(), Some("fix/tabs"));
            let mut watches = Watches::default();
            watches.declare_repos(std::slice::from_ref(&tables));
            let list = tables.join(".git/reftable").join(TABLES);
            assert!(list.is_file() && watches.interest().wants(&list));
        }

        // Most of the filesystem is not a repository, and that is not news.
        assert_eq!(git_branch(&root.join("nowhere")), None);
        let _ = delete::dir_all(&root);
    }

    /// As the sidebar has them, not as the disk does.
    #[test]
    fn what_a_walk_finds_is_in_order() {
        let root = crate::testing::temp_path("in-order");
        std::fs::create_dir_all(root.join("mid")).unwrap();
        let names = ["alpha", "Beta", "c", "émile", "mid/in", "q", "Zeta"];
        for name in [4, 0, 6, 2, 5, 3, 1] {
            std::fs::write(root.join(names[name]), "").unwrap();
        }
        let found: Vec<PathBuf> = files_under(&root, &[]).collect();
        assert_eq!(found, names.map(|name| root.join(name)));
    }

    #[test]
    fn a_search_walks_past_what_git_ignores() {
        let root = crate::testing::temp_root().join(format!("te-walk-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        for dir in [".git", "target", "src"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join(".gitignore"), "target\n").unwrap();
        std::fs::write(root.join("target/built.rs"), "").unwrap();
        std::fs::write(root.join("src/a.rs"), "").unwrap();
        let found: Vec<PathBuf> = files_under(&root, &[]).collect();
        assert!(found.contains(&root.join("src/a.rs")));
        assert!(!found.contains(&root.join("target/built.rs")));
        let _ = delete::dir_all(&root);
    }

    /// The same in a worktree, where `.git` is a file and what is ignored for
    /// the whole repository is said in the directory the worktrees share.
    #[test]
    fn a_search_in_a_worktree_walks_past_what_git_ignores() {
        let root = crate::testing::temp_path("walk-worktree");
        let real = root.join("main/.git/worktrees/side");
        let side = root.join("side");
        for dir in [&real, &root.join("main/.git/info"), &side.join("deep/out"), &side.join("logs")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(side.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
        std::fs::write(real.join("commondir"), "../..\n").unwrap();
        std::fs::write(root.join("main/.git/info/exclude"), "*.secret\n").unwrap();
        std::fs::write(side.join(".gitignore"), "*/out/\nlogs/*\n!logs/keep\n").unwrap();
        for file in ["deep/out/built.rs", "deep/a.rs", "logs/old", "logs/keep", "b.secret"] {
            std::fs::write(side.join(file), "").unwrap();
        }
        let mut found: Vec<String> = files_under(&side, &[".git".into(), ".gitignore".into()])
            .map(|path| path.strip_prefix(&side).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        found.sort();
        assert_eq!(found, ["deep/a.rs", "logs/keep"]);
        let _ = delete::dir_all(&root);
    }

    /// The folder a search is asked of is searched, whatever leaves it out; what
    /// is below it is still held to the rules, by its path from there.
    #[test]
    fn a_folder_left_out_is_searched_when_it_is_the_one_asked_of() {
        for rule in ["vendor", "/vendor/", "vendor/*", "vendor/**", "**/vendor/**", "vendor/*/\nvendor/*.js"] {
            let root = crate::testing::temp_path("left-out");
            for dir in [".git", "vendor/one/vendor", "vendor/two/out", "vendor/.cache"] {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            std::fs::write(root.join(".gitignore"), format!("{rule}\n")).unwrap();
            std::fs::write(root.join("vendor/two/.gitignore"), "out\n").unwrap();
            for file in ["vendor/top.js", "vendor/one/a.js", "vendor/one/vendor/deep.js", "vendor/two/b.js", "vendor/two/out/c.js", "vendor/.cache/d.js"] {
                std::fs::write(root.join(file), "").unwrap();
            }
            let found = |folder: &str, ignore: &[&str], reach: Reach| {
                let folder = root.join(folder);
                let ignore: Vec<String> = ignore.iter().map(|name| name.to_string()).collect();
                let mut found: Vec<String> = files_included(&folder, &ignore, reach, Included::default(), |_| true)
                    .filter(|path| path.extension().is_some_and(|end| end == "js"))
                    .map(|path| slashed(path.strip_prefix(&folder).unwrap()).into_owned())
                    .collect();
                found.sort();
                found
            };
            let all = Reach::default();
            assert_eq!(found("", &[], all), [""; 0], "{rule}");
            let inside = found("vendor", &["vendor"], all);
            assert_eq!(inside, [".cache/d.js", "one/a.js", "top.js", "two/b.js"], "{rule}");
            assert!(found("vendor/two", &["vendor", "two"], all).contains(&"b.js".to_string()), "{rule}");
            // And each of the boxes about which files.
            let every = found("", &[], Reach { gitignore: false, ..all });
            assert_eq!(every.len(), 6, "{rule}: {every:?}");
            assert_eq!(found("", &["vendor"], Reach { gitignore: false, ..all }), [""; 0]);
            assert!(!found("vendor", &[], Reach { hidden: false, ..all }).contains(&".cache/d.js".to_string()));
            assert_eq!(found("vendor/.cache", &[], Reach { hidden: false, ..all }), ["d.js"], "{rule}");
            let _ = delete::dir_all(&root);
        }
    }

    /// Followed, a link leads to its file, once, by the file's own name; and a
    /// ring of them ends.
    #[test]
    #[cfg(unix)]
    fn a_search_follows_links_when_told_to() {
        let root = crate::testing::temp_path("follow-links");
        std::fs::create_dir_all(root.join("in/deep")).unwrap();
        std::fs::create_dir_all(root.join("out")).unwrap();
        std::fs::write(root.join("in/a.txt"), "x\n").unwrap();
        std::fs::write(root.join("out/b.txt"), "x\n").unwrap();
        std::os::unix::fs::symlink(root.join("out"), root.join("in/linked")).unwrap();
        std::os::unix::fs::symlink(root.join("in/a.txt"), root.join("in/again.txt")).unwrap();
        std::os::unix::fs::symlink(root.join("in"), root.join("in/deep/ring")).unwrap();
        for (links, expected) in [(false, vec!["in/a.txt"]), (true, vec!["in/a.txt", "out/b.txt"])] {
            let (mut request, _resume, _asked) = asking(vec![root.join("in")], "x", HashMap::new());
            request.reach.links = links;
            let (tx, rx) = crossbeam_channel::unbounded();
            search(request, tx);
            let real = crate::disk::real(&root).unwrap();
            let mut found: Vec<PathBuf> = answers(&rx).into_iter().map(|hits| hits.path).collect();
            found.sort();
            assert_eq!(found, expected.iter().map(|path| real.join(path)).collect::<Vec<_>>());
        }
        let _ = delete::dir_all(&root);
    }

    /// The files that do not hold it: the text of an open one is its buffer's,
    /// and what is not text is in neither list.
    #[test]
    fn a_search_lists_the_files_without_a_text() {
        let root = crate::testing::temp_path("without");
        std::fs::create_dir_all(&root).unwrap();
        for (name, text) in [("has.txt", "a needle\n"), ("not.txt", "hay\n"), ("empty.txt", ""), ("open.txt", "needle\n"), ("bytes.bin", "\0\0")] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let real = crate::disk::real(&root).unwrap();
        let open = HashMap::from([(real.join("open.txt"), Rope::from_str("typed over\n"))]);
        for (query, any) in [("needle", Matching::default()), (r"a needle\n|^needle", Matching { regex: true, ..Default::default() })] {
            let (mut request, _resume, _asked) = asking(vec![root.clone()], query, open.clone());
            request.how = any;
            request.without = true;
            let (tx, rx) = crossbeam_channel::unbounded();
            search(request, tx);
            let mut found: Vec<String> = answers(&rx).into_iter().map(|hits| hits.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
            found.sort();
            assert_eq!(found, ["empty.txt", "not.txt", "open.txt"]);
        }
        let _ = delete::dir_all(&root);
    }

    /// Every line of a match is shown, once, whatever is around it.
    #[test]
    fn a_match_across_lines_shows_all_of_them() {
        let shown = |text: &str, query: &str, context: usize| {
            let how = Matching { regex: true, ..Default::default() };
            let pattern = crate::state::needle::Pattern::new(query, how, " ").unwrap();
            let looked = hits_in(Path::new("/x"), &Rope::from_str(text), &pattern, context, None);
            let hits = looked.hits.unwrap();
            (hits.matches, hits.lines.iter().map(|line| (line.line, line.col)).collect::<Vec<_>>())
        };
        let text = "0\na\r\nb\n3\n4\na\nb a\nb\n";
        assert_eq!(shown(text, r"a\nb", 0), (3, vec![(1, Some(0)), (2, None), (5, Some(0)), (6, None), (7, None)]));
        assert_eq!(shown(text, r"a\nb", 1), (3, vec![(0, None), (1, Some(0)), (2, None), (3, None), (4, None), (5, Some(0)), (6, None), (7, None)]));
        // One that ends with a break ends on the line after it, which has to be
        // there for the break to go.
        assert_eq!(shown("x\ny\nz\n", r"x\n", 0), (1, vec![(0, Some(0)), (1, None)]));
        assert_eq!(shown("x\ny\n", r"y\n", 0), (1, vec![(1, Some(0)), (2, None)]));
    }

    /// Which files a search looks in: any of the globs, none of those after a
    /// `!`, and still nothing git ignores.
    /// A walk is told of what it leaves out and of what it cannot read, so it
    /// can be stopped among files of which none is looked for.
    #[test]
    fn a_walk_is_asked_about_at_every_entry() {
        let root = crate::testing::temp_path("walked");
        std::fs::create_dir_all(root.join("a")).unwrap();
        for n in 0..20 {
            std::fs::write(root.join(format!("a/{n}.txt")), "").unwrap();
        }
        let walk = |go: &dyn Fn(bool) -> bool| files_included(&root, &[], Reach::default(), Included::new("*.none", &root).unwrap(), go).count();
        let seen = std::cell::Cell::new(0);
        let count = |_: bool| {
            seen.set(seen.get() + 1);
            true
        };
        assert_eq!((walk(&count), seen.get()), (0, 22));
        seen.set(0);
        assert_eq!((walk(&|is_read| count(is_read) && seen.get() < 5), seen.get()), (0, 5));
        // A folder that is not there is one it cannot read.
        let unread = std::cell::Cell::new(0);
        let gone = files_included(&root.join("gone"), &[], Reach::default(), Included::default(), |is_read| {
            unread.set(unread.get() + usize::from(!is_read));
            true
        });
        assert_eq!((gone.count(), unread.get()), (0, 1));
        crate::workers::delete::dir_all(&root).unwrap();
    }

    #[test]
    fn a_search_looks_only_in_the_files_named() {
        let root = crate::testing::temp_path("globs");
        for dir in [".git", "src/deep", "tests", "gen"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join(".gitignore"), "gen\nlocal.rs\n").unwrap();
        for file in ["src/a.rs", "src/deep/b.toml", "src/a.min.js", "tests/t.rs", "gen/g.rs", "local.rs", "c.md"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        let found = |typed: &str| {
            let mut found: Vec<String> = files_included(&root, &[], Reach::default(), Included::new(typed, &root).unwrap(), |_| true)
                .map(|path| path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"))
                .collect();
            found.sort();
            found.join(" ")
        };
        assert_eq!(found("*.rs"), "src/a.rs tests/t.rs");
        assert_eq!(found("*.{rs,md}, *.toml"), "c.md src/a.rs src/deep/b.toml tests/t.rs");
        assert_eq!(found("*.rs, !tests"), "src/a.rs");
        assert_eq!(found("!tests, *.rs"), "src/a.rs", "what is left out wins, wherever it is said");
        assert_eq!(found("src, !*.min.js"), "src/a.rs src/deep/b.toml");
        assert_eq!(found("/src/*.js"), "src/a.min.js");
        assert_eq!(found("! src , !.git, !.gitignore"), "c.md tests/t.rs");
        assert_eq!(found(" , "), found(""));
        assert_eq!(found("./src/*.js"), "src/a.min.js");
        assert_eq!(found("./src, !./src/deep"), "src/a.min.js src/a.rs");
        let whole = |name: &str| root.join(name).to_string_lossy().into_owned();
        assert_eq!(found(&whole("src")), "src/a.min.js src/a.rs src/deep/b.toml");
        assert_eq!(found(&format!("{}, !{}", whole("src"), whole("src/deep"))), "src/a.min.js src/a.rs");
        assert_eq!(found(&root.to_string_lossy()), found(""), "what is searched, whole");
        assert_eq!(found(&root.parent().unwrap().to_string_lossy()), found(""), "or what it is in");
        assert_eq!(found("/nowhere/src"), "");
        #[cfg(windows)]
        assert_eq!(found(r"src\deep"), "src/deep/b.toml");
        assert!(Included::new("a{b", &root).is_err());

        // Picked by itself, a file is one of the files too.
        let (mut request, _resume, _asked) = asking(vec![root.join("src/a.rs")], "x", HashMap::new());
        request.include = "*.md".into();
        std::fs::write(root.join("src/a.rs"), "x\n").unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        search(request, tx);
        assert!(answers(&rx).is_empty());
        let _ = delete::dir_all(&root);
    }

    #[test]
    fn a_folder_is_listed_in_the_order_asked_for() {
        use crate::state::filetree::Order;
        use crate::user::settings::TreeOrder;
        let root = crate::testing::temp_root().join(format!("te-order-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(root.join("lib.d")).unwrap();
        let start = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        for (at, name) in ["image10.png", "image2.png", "Image1.rs", "zeta", "image02.txt"].into_iter().enumerate() {
            let file = std::fs::File::create(root.join(name)).unwrap();
            file.set_modified(start + Duration::from_secs(at as u64)).unwrap();
        }
        let names = |order: Order| list_dir(&root, order).entries.iter().map(|entry| entry.name.clone()).collect::<Vec<_>>().join(" ");
        let by = |by: TreeOrder| Order { by, ..Default::default() };
        assert_eq!(names(Order::default()), "lib.d Image1.rs image2.png image02.txt image10.png zeta");
        assert_eq!(names(Order { is_by_digit: true, ..Default::default() }), "lib.d image02.txt Image1.rs image10.png image2.png zeta");
        assert_eq!(names(Order { is_mixed: true, ..Default::default() }), "Image1.rs image2.png image02.txt image10.png lib.d zeta");
        assert_eq!(names(by(TreeOrder::Extension)), "lib.d zeta image2.png image10.png Image1.rs image02.txt");
        assert_eq!(names(by(TreeOrder::Modified)), "lib.d image02.txt zeta Image1.rs image2.png image10.png");
        let _ = delete::dir_all(&root);
    }

    /// The sidebar shows the filesystem, not a filtered view of it: a folder
    /// its parent's `.gitignore` excludes still lists its children, or an
    /// expanded row looks empty while holding a whole project.
    #[test]
    fn a_listing_hides_nothing() {
        let root = crate::testing::temp_root().join(format!("te-list-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(root.join("projects/bichos")).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), "projects/**\n").unwrap();
        std::fs::write(root.join("projects/.hidden"), "").unwrap();
        std::fs::write(root.join("visible.rs"), "").unwrap();

        let mut names: Vec<String> = list_dir(&root, Default::default()).entries.iter().map(|e| e.name.clone()).collect();
        names.sort();
        assert_eq!(names, [".git", ".gitignore", "projects", "visible.rs"]);

        // And inside the ignored folder, which is where the empty row was.
        let mut names: Vec<String> = list_dir(&root.join("projects"), Default::default())
            .entries
            .iter()
            .map(|e| e.name.clone())
            .collect();
        names.sort();
        assert_eq!(names, [".hidden", "bichos"]);

        let _ = delete::dir_all(&root);
    }

    /// Where a link cannot be made, what it leads to is copied, and one that
    /// leads round to itself is refused rather than followed.
    #[test]
    fn what_a_link_leads_to_can_be_copied_in_its_place() {
        let root = crate::testing::temp_path("led-to");
        std::fs::create_dir_all(root.join("real/deep")).unwrap();
        std::fs::create_dir_all(root.join("work")).unwrap();
        std::fs::write(root.join("real/deep/a.txt"), "a").unwrap();
        #[cfg(unix)]
        use std::os::unix::fs::{symlink as link_dir, symlink as link_file};
        #[cfg(windows)]
        use std::os::windows::fs::{symlink_dir as link_dir, symlink_file as link_file};
        let made = link_dir(root.join("real"), root.join("work/folder"))
            .and_then(|()| link_file(root.join("real/deep/a.txt"), root.join("work/file")))
            .and_then(|()| link_dir(&root, root.join("work/round")))
            .and_then(|()| link_dir(root.join("nowhere"), root.join("work/lost")));
        if made.is_err() {
            return;
        }
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut task = Work::new("Copying").start(&tx);
        let going = AtomicBool::new(false);
        let mut copy = |from: &str, to: &str, led: &mut Vec<PathBuf>| {
            let mut copying = Copying { led: led.clone(), ..Copying::new(&mut task, &going) };
            copy_led_to(&root.join("work").join(from), &root.join(to), &mut copying)
        };
        copy("folder", "copied", &mut Vec::new()).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("copied/deep/a.txt")).unwrap(), "a");
        copy("file", "copied.txt", &mut Vec::new()).unwrap();
        assert!(!root.join("copied.txt").is_symlink());
        assert!(copy("round", "work/again", &mut Vec::new()).is_err());
        assert!(copy("folder", "real/deep/again", &mut Vec::new()).is_err());
        assert!(copy("folder", "twice", &mut vec![root.join("real")]).is_err());
        assert!(copy("lost", "lost", &mut Vec::new()).is_err());
        // Copied whole, with links wherever they can be made.
        std::fs::create_dir_all(root.join("pair")).unwrap();
        link_dir(root.join("real"), root.join("pair/folder")).unwrap();
        copy_path(&root.join("pair"), &root.join("pair-copy"), &mut Copying::new(&mut task, &going)).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("pair-copy/folder/deep/a.txt")).unwrap(), "a");
        assert!(root.join("pair-copy/folder").is_symlink());
    }

    /// Long enough to be copied in pieces or not, a file keeps what Finder knows of it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_copy_keeps_the_tags_and_the_dates() {
        let root = crate::testing::temp_path("copied-whole");
        std::fs::create_dir_all(&root).unwrap();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut task = Work::new("Copying").start(&tx);
        let going = AtomicBool::new(false);
        let at = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        for long in [10, 9 * 1024 * 1024] {
            let (from, to) = (root.join(format!("{long}")), root.join(format!("{long} copy")));
            std::fs::write(&from, vec![b'x'; long]).unwrap();
            std::fs::File::options().write(true).open(&from).unwrap().set_modified(at).unwrap();
            let ask = |program: &str, args: &[&str], path: &Path| {
                let out = std::process::Command::new(program).args(args).arg(path).output().unwrap();
                assert!(out.status.success(), "{program}: {}", String::from_utf8_lossy(&out.stderr));
                String::from_utf8(out.stdout).unwrap()
            };
            ask("xattr", &["-w", "com.apple.metadata:_kMDItemUserTags", "red"], &from);
            ask("chmod", &["+a", "everyone allow read"], &from);
            copy_path(&from, &to, &mut Copying::new(&mut task, &going)).unwrap();
            assert_eq!(std::fs::metadata(&to).unwrap().len(), long as u64);
            assert_eq!(ask("xattr", &["-p", "com.apple.metadata:_kMDItemUserTags"], &to).trim(), "red", "{long}");
            assert!(ask("ls", &["-le"], &to).contains("everyone allow read"), "{long}");
            assert_eq!(std::fs::metadata(&to).unwrap().modified().unwrap(), at, "{long}");
        }
    }

    /// By another name for its folder, another link to it, or another way to
    /// write it, a file is asked to be copied onto itself, which would empty it.
    #[test]
    fn a_file_copied_onto_itself_is_left_whole() {
        let root = crate::testing::temp_path("onto-itself");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut task = Work::new("Copying").start(&tx);
        let going = AtomicBool::new(false);
        let file = root.join("folder/a.txt");
        std::fs::write(&file, "text").unwrap();
        std::fs::hard_link(&file, root.join("hard")).unwrap();
        let mut names = vec![file.clone(), root.join("folder/../folder/a.txt")];
        #[cfg(unix)]
        {
            names.push(root.join("hard"));
            std::os::unix::fs::symlink("folder", root.join("linked")).unwrap();
            std::os::unix::fs::symlink("folder/a.txt", root.join("link")).unwrap();
            names.extend([root.join("linked/a.txt"), root.join("link")]);
        }
        if cfg!(any(windows, target_os = "macos")) {
            names.push(root.join("folder/A.TXT"));
        }
        for name in names {
            assert!(copy_path(&file, &name, &mut Copying::new(&mut task, &going)).is_err(), "{}", name.display());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "text", "{}", name.display());
        }
        #[cfg(unix)]
        {
            assert!(copy_path(&root.join("folder"), &root.join("linked"), &mut Copying::new(&mut task, &going)).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "text");
        }
    }

    /// Finder locks a file with a flag, which its copy has too.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_locked_file_is_copied() {
        let root = crate::testing::temp_path("copied-locked");
        std::fs::create_dir_all(&root).unwrap();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut task = Work::new("Copying").start(&tx);
        let going = AtomicBool::new(false);
        let (from, to) = (root.join("locked"), root.join("locked copy"));
        std::fs::write(&from, "text").unwrap();
        let flag = |flag: &str, path: &Path| assert!(std::process::Command::new("chflags").arg(flag).arg(path).status().unwrap().success());
        flag("uchg", &from);
        let copied = copy_path(&from, &to, &mut Copying::new(&mut task, &going));
        // For the folder of the tests to be deleted.
        for path in [&from, &to] {
            flag("nouchg", path);
        }
        copied.unwrap();
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "text");
    }

    /// A copy that is stopped takes back what it made and nothing else: what
    /// was there, and what somebody put there since, stays.
    #[test]
    fn a_stopped_copy_leaves_nothing_of_its_own() {
        let root = crate::testing::temp_path("stopped-copy");
        for dir in ["from/new", "to/kept"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in ["from/new/a", "from/b", "to/kept/c"] {
            std::fs::write(root.join(file), file).unwrap();
        }
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut task = Work::new("Copying").start(&tx);
        let cancel = AtomicBool::new(false);
        let mut copying = Copying::new(&mut task, &cancel);
        copy_through(&root.join("from"), &root.join("to"), &mut copying).unwrap();
        copy_through(&root.join("from"), &root.join("whole"), &mut copying).unwrap();
        std::fs::write(root.join("whole/new/theirs"), "").unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(copy_path(&root.join("from"), &root.join("late"), &mut copying).unwrap_err().to_string(), "stopped");
        assert!(root.join("to/kept/c").exists() && root.join("from/new/a").exists());
        assert!(!root.join("to/b").exists() && !root.join("to/new").exists() && !root.join("late").exists());
        assert!(root.join("whole/new/theirs").exists() && !root.join("whole/new/a").exists() && !root.join("whole/b").exists());
        // A move is a copy and then a deletion, and is stopped before either.
        assert!(move_path(&root.join("from"), &root.join("late"), &mut Copying::new(&mut task, &cancel), &[]).is_err());
        assert!(root.join("from/b").exists());
    }

    /// A link to a folder opens like a folder, and says it is a link.
    #[cfg(unix)]
    #[test]
    fn a_symlinked_folder_is_a_folder_and_is_marked() {
        let root = crate::testing::temp_root().join(format!("te-link-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real.rs"), "").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        std::os::unix::fs::symlink(root.join("real.rs"), root.join("link.rs")).unwrap();

        assert!(!list_dir(&root, Default::default()).is_link && list_dir(&root.join("link"), Default::default()).is_link, "a root learns it from its own");
        let mut entries = list_dir(&root, Default::default()).entries;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let seen: Vec<(&str, bool, bool)> = entries
            .iter()
            .map(|e| (e.name.as_str(), e.is_dir, e.is_link))
            .collect();
        assert_eq!(
            seen,
            [
                ("link", true, true),
                ("link.rs", false, true),
                ("real", true, false),
                ("real.rs", false, false),
            ]
        );

        let _ = delete::dir_all(&root);
    }

    /// One watcher, many scopes: a folder the sidebar and an open file both
    /// want is watched once, and collapsing it in the sidebar does not take
    /// the watch away from the editor.
    /// What the watcher lets through. A folder the sidebar shows is watched for
    /// its *contents* — a file appearing in it is a row that has to appear,
    /// open or not — and every other folder is watched for the few files
    /// something here is holding.
    #[test]
    fn only_what_something_here_is_holding_gets_past_the_watcher() {
        let dir = |s: &str| PathBuf::from(s);
        let mut watches = Watches::default();
        // The sidebar shows `/p`. A file is open in `/p/build`, which it does
        // not show, and the repository is `/p/.git`.
        watches.declare(WatchScope::Tree, vec![dir("/p")], Vec::new());
        watches.declare(
            WatchScope::Docs,
            vec![dir("/p/build")],
            vec![dir("/p/build/out.rs")],
        );
        watches.declare(
            WatchScope::Repos,
            vec![dir("/p/.git")],
            vec![dir("/p/.git/HEAD")],
        );
        let wants = watches.interest();

        // Anything at all in the folder on screen.
        assert!(wants.wants(&dir("/p/new-file.txt")));
        assert!(wants.wants(&dir("/p/a-folder")));
        // And that folder itself, which can be renamed or deleted under us.
        assert!(wants.wants(&dir("/p")));
        // The file that is open, and the branch.
        assert!(wants.wants(&dir("/p/build/out.rs")));
        assert!(wants.wants(&dir("/p/.git/HEAD")));

        // But not the five hundred other files the build wrote beside it, and
        // not what git rewrites on every `git status`. These are the events
        // that used to cross to the UI thread to be looked up and dropped.
        assert!(!wants.wants(&dir("/p/build/out.o")));
        assert!(!wants.wants(&dir("/p/build/tmp/thing")));
        assert!(!wants.wants(&dir("/p/.git/index")));
        assert!(!wants.wants(&dir("/p/.git/index.lock")));
        assert!(!wants.wants(&dir("/p/.git/refs/heads/main")));
    }

    #[test]
    fn scopes_share_one_watch_and_only_the_last_one_out_drops_it() {
        let dir = |s: &str| PathBuf::from(s);
        let sorted = |mut v: Vec<PathBuf>| {
            v.sort();
            v
        };
        let mut watches = Watches::default();

        watches.declare(WatchScope::Tree, vec![dir("/p"), dir("/p/src")], Vec::new());
        watches.declare(WatchScope::Docs, vec![dir("/p/src")], vec![dir("/p/src/a.rs")]);
        let (drop, add) = watches.diff();
        assert!(drop.is_empty());
        assert_eq!(sorted(add), [dir("/p"), dir("/p/src")]);
        // What the debouncer would have installed.
        watches.installed = [dir("/p"), dir("/p/src")].into_iter().collect();

        // The sidebar collapses `/p/src`; the open file in it still wants it.
        watches.declare(WatchScope::Tree, vec![dir("/p")], Vec::new());
        let (drop, add) = watches.diff();
        assert!(drop.is_empty() && add.is_empty());

        // The tab closes too, and now nobody wants it.
        watches.declare(WatchScope::Docs, Vec::new(), Vec::new());
        let (drop, add) = watches.diff();
        assert_eq!(drop, [dir("/p/src")]);
        assert!(add.is_empty());
    }

    fn asking(roots: Vec<PathBuf>, query: &str, open: HashMap<PathBuf, Rope>) -> (Search, Sender<bool>, Arc<std::sync::atomic::AtomicU64>) {
        let (resume_tx, resume) = crossbeam_channel::unbounded();
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
        let search = Search {
            roots,
            query: query.into(),
            how: Matching { whole_word: true, ..Default::default() },
            separators: " ;=".into(),
            without: false,
            context: 1,
            limits: crate::user::find::Find::default().limits(None),
            ignore: vec!["skipped".into()],
            reach: Reach::default(),
            include: String::new(),
            only: None,
            open,
            generation: 1,
            asked: Arc::downgrade(&asked),
            resume,
        };
        (search, resume_tx, asked)
    }

    use crate::testing::{said, PATIENCE};

    fn answers(rx: &Receiver<Action>) -> Vec<FileHits> {
        let mut files = Vec::new();
        loop {
            match said(rx, PATIENCE).expect("no reply") {
                Action::SearchResults { files: batch, done, .. } => {
                    files.extend(batch);
                    if done {
                        return files;
                    }
                }
                _ => panic!("not an answer about a search"),
            }
        }
    }

    /// Two folders on show, one inside the other: what is in both is one file.
    #[test]
    fn a_folder_inside_another_is_not_looked_in_twice() {
        let orchard = crate::testing::temp_path("nested");
        let (shed, attic) = (orchard.join("shed"), orchard.join("shed/attic"));
        std::fs::create_dir_all(&attic).unwrap();
        std::fs::create_dir(orchard.join(".git")).unwrap();
        std::fs::write(orchard.join(".gitignore"), "attic\n").unwrap();
        for file in [orchard.join("tree.txt"), shed.join("box.txt"), attic.join("jar.txt")] {
            std::fs::write(file, "pear\n").unwrap();
        }
        let named = |paths: Vec<PathBuf>| {
            let mut names: Vec<String> = paths.iter().map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        // What the outer one leaves out is looked in when it is asked for.
        for (roots, expected) in [
            (vec![orchard.clone(), shed.clone()], vec!["box.txt", "tree.txt"]),
            (vec![attic.clone(), orchard.clone(), shed.clone(), attic.join("jar.txt")], vec!["box.txt", "jar.txt", "tree.txt"]),
        ] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let (asked, _resume, _generation) = asking(roots.clone(), "pear", HashMap::new());
            search(asked, tx.clone());
            assert_eq!(named(answers(&rx).into_iter().map(|hits| hits.path).collect()), expected);

            let generation = Arc::new(std::sync::atomic::AtomicU64::new(1));
            find_files(&roots, "txt", Match::Plain, false, &[], 1, &Arc::downgrade(&generation), tx);
            let mut found = Vec::new();
            while let Some(Action::FilesNamed { paths, done, .. }) = said(&rx, Duration::from_secs(10)) {
                found.extend(paths.into_iter().map(PathBuf::from));
                if done {
                    break;
                }
            }
            assert_eq!(named(found), expected);
        }
    }

    /// An open file is searched as its buffer holds it, a closed one as its
    /// disk does, and a name in the ignore list is not walked into.
    #[test]
    fn a_search_reads_the_buffer_the_user_has() {
        let root = crate::testing::temp_root().join(format!("te-search-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(root.join("skipped")).unwrap();
        std::fs::write(root.join("open.rs"), "nothing on disk\n").unwrap();
        std::fs::write(root.join("closed.rs"), "one\nlet needle = 1;\nneedles\nthree\n").unwrap();
        std::fs::write(root.join("skipped/x.rs"), "needle\n").unwrap();
        let open = HashMap::from([(root.join("open.rs"), Rope::from_str("a needle\n"))]);
        let (request, _resume, _asked) = asking(vec![root.clone()], "Needle", open);
        let (tx, rx) = crossbeam_channel::unbounded();
        search(request, tx);
        let mut files = answers(&rx);
        files.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(files.len(), 2, "{files:?}");
        let closed = &files[0];
        assert_eq!(closed.path, root.join("closed.rs"));
        assert_eq!(closed.matches, 1, "`needles` is not the word");
        let lines: Vec<(usize, &str, Option<usize>)> =
            closed.lines.iter().map(|l| (l.line, l.text.as_str(), l.col)).collect();
        assert_eq!(lines, [(0, "one", None), (1, "let needle = 1;", Some(4)), (2, "needles", None)]);
        assert_eq!(files[1].path, root.join("open.rs"));
        assert_eq!(files[1].lines[0].text, "a needle");
        let _ = delete::dir_all(&root);
    }

    /// A minified file is left out whole and a very long line by itself, as a
    /// match and as context, and both are counted. Asked for, they are there.
    #[test]
    fn a_search_leaves_out_lines_nobody_wrote() {
        let root = crate::testing::temp_root().join(format!("te-minified-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let long = "needle ".repeat(3_000);
        std::fs::write(root.join("app.min.js"), &long).unwrap();
        std::fs::write(root.join("other.min.js"), "nothing ".repeat(3_000)).unwrap();
        let code = "let x = 1;\n".repeat(200);
        std::fs::write(root.join("code.js"), format!("{long}\nlet needle = 1;\n{long}\n{code}")).unwrap();
        for open in [false, true] {
            let buffers = match open {
                true => HashMap::from([(root.join("app.min.js"), Rope::from_str(&long))]),
                false => HashMap::new(),
            };
            for minified in [false, true] {
                let (mut request, _resume, _asked) = asking(vec![root.clone()], "needle", buffers.clone());
                request.limits = request.limits.filter(|_| !minified);
                let (tx, rx) = crossbeam_channel::unbounded();
                search(request, tx);
                let (mut files, mut left_out) = (Vec::new(), LeftOut::default());
                while let Some(Action::SearchResults { files: batch, left_out: more, .. }) = said(&rx, Duration::ZERO) {
                    files.extend(batch);
                    left_out += more;
                }
                files.sort_by(|a, b| a.path.cmp(&b.path));
                let shown: Vec<(usize, Vec<usize>)> =
                    files.iter().map(|file| (file.matches, file.lines.iter().map(|line| line.line).collect())).collect();
                match minified {
                    true => {
                        assert_eq!(shown, [(3_000, vec![0]), (6_001, vec![0, 1, 2, 3])]);
                        assert_eq!(left_out, LeftOut::default());
                    }
                    false => {
                        assert_eq!(shown, [(1, vec![1])]);
                        assert_eq!(left_out, LeftOut { unread: 0, minified: 1, long_lines: 2 });
                    }
                }
            }
        }
        let _ = delete::dir_all(&root);
    }

    /// A regex is matched a line at a time, with its own idea of what matches.
    #[test]
    fn a_regex_search_finds_what_the_pattern_says() {
        let root = crate::testing::temp_root().join(format!("te-regex-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.rs"), "let x = 1;\nlet yy=22;\nnothing\n").unwrap();
        let (mut request, _resume, _asked) = asking(vec![root.clone()], r"(\w+)\s*=\s*\d+", HashMap::new());
        request.how = Matching { regex: true, ..Default::default() };
        request.context = 0;
        let (tx, rx) = crossbeam_channel::unbounded();
        search(request, tx);
        let files = answers(&rx);
        assert_eq!(files.len(), 1);
        let lines: Vec<(usize, Option<usize>)> = files[0].lines.iter().map(|l| (l.line, l.col)).collect();
        assert_eq!(lines, [(0, Some(4)), (1, Some(4))]);
        assert_eq!(files[0].matches, 2);
        let _ = delete::dir_all(&root);
    }

    /// Past every `PAUSE_EVERY` matches the walk asks before going on, and
    /// what it found by then is already on its way.
    #[test]
    fn a_long_search_asks_before_going_on() {
        let root = crate::testing::temp_root().join(format!("te-pause-{}", std::process::id()));
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("many.txt"), "a\n".repeat(PAUSE_EVERY + 1)).unwrap();
        let (request, resume, asked) = asking(vec![root.clone()], "a", HashMap::new());
        let (tx, rx) = crossbeam_channel::unbounded();
        let walk = std::thread::spawn(move || search(request, tx));
        let first = said(&rx, PATIENCE).expect("no reply");
        assert!(matches!(first, Action::SearchResults { done: false, ref files, .. } if files.len() == 1));
        let paused = said(&rx, PATIENCE).expect("no reply");
        assert!(matches!(paused, Action::SearchPaused { matches, .. } if matches == PAUSE_EVERY + 1));
        resume.send(true).unwrap();
        assert!(answers(&rx).is_empty());
        walk.join().unwrap();

        // Its tab closed, nobody is asking: nothing is walked, or said.
        let (request, _resume, closed) = asking(vec![root.clone()], "a", HashMap::new());
        drop((asked, closed));
        let (tx, rx) = crossbeam_channel::unbounded();
        search(request, tx);
        assert!(said(&rx, Duration::ZERO).is_none(), "a search nobody has was answered");
        let _ = delete::dir_all(&root);
    }

}

/// What the names under the carets turned out to be.
///
/// Each spec is tried at every place it could be, in the order
/// [`Spec::candidates`] lists them: the name as written first, everywhere, and
/// only then the same name with a suffix on it. So `./util` beside the file
/// beats `./util.js` two folders up, which is what an import means.
///
/// Bounded by the carets times the roots times the suffix list — a few hundred
/// `metadata` calls in the worst case, on a worker, once per keystroke that
/// asked for it. Nothing is walked and no directory is read.
fn resolved(
    specs: Vec<Vec<crate::state::paths::Spec>>,
    bases: &[PathBuf],
    extensions: &[String],
) -> Action {
    let mut found = Vec::new();
    let mut missed = Vec::new();
    for group in specs {
        // The first reading of this name that is really there. A group is two
        // entries at most and the second is only reached when the first is not
        // a file, so a name that resolves costs exactly what it always did.
        let hit = group
            .iter()
            .find_map(|spec| find(spec, bases, extensions).map(|found| (spec, found)));
        match hit {
            Some((spec, (path, dir))) => found.push(crate::state::action::Resolved {
                path,
                dir,
                line: spec.line,
                col: spec.col,
            }),
            // Reported as the narrowest reading — what the user actually
            // pointed at. The whole line is tried first because it is more
            // often the name, but saying "no such file: <a line of code>" back
            // to somebody who selected one word in it is not an answer.
            None => {
                if let Some(spec) = group.into_iter().next_back() {
                    missed.push(spec.text);
                }
            }
        }
    }
    Action::PathsResolved { found, missed }
}

/// The first place a name is really at, and whether it is a folder.
fn find(
    spec: &crate::state::paths::Spec,
    bases: &[PathBuf],
    extensions: &[String],
) -> Option<(PathBuf, bool)> {
    let candidates = spec.candidates(bases);
    let at = |path: &Path| std::fs::metadata(path).ok().map(|m| m.is_dir());
    for path in &candidates {
        if let Some(dir) = at(path) {
            return Some((path.clone(), dir));
        }
    }
    // Nothing as written. An import is allowed to leave the suffix off, and to
    // mean the folder's index file rather than the folder — but only when the
    // name has no suffix already, or `README.md` would be hunted for as
    // `README.md.js`.
    if spec.text.rsplit('/').next().is_some_and(|n| n.contains('.')) {
        return None;
    }
    for path in &candidates {
        for extension in extensions {
            let mut with = path.clone().into_os_string();
            with.push(extension);
            let with = PathBuf::from(with);
            if at(&with) == Some(false) {
                return Some((with, false));
            }
            for stem in ["index", "mod"] {
                let inside = path.join(format!("{stem}{extension}"));
                if at(&inside) == Some(false) {
                    return Some((inside, false));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod resolve_tests {
    use super::*;

    /// What the walks over a project cost, and the diff after a format.
    #[test]
    #[ignore = "a measurement, not an assertion: make bench-search"]
    fn what_a_search_costs() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let ignore = vec!["target".to_string(), ".git".to_string()];
        let asked = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let (workers, rx) = crate::workers::Workers::new();
        let say = |what: &str, took: Duration, found: usize| {
            println!("{what:<34} {:>9.1} ms, {found} found", took.as_secs_f64() * 1e3);
        };
        for (query, regex) in [("zzqqnotthere", false), ("ParseState", false), ("the", false), ("fn \\w+_costs", true)] {
            for _ in 0..3 {
                let (_go, resume) = crossbeam_channel::unbounded();
                let began = std::time::Instant::now();
                workers.fs.search(Search {
                    roots: vec![root.clone()],
                    query: query.into(),
                    how: Matching { regex, ..Default::default() },
                    separators: String::new(),
                    without: false,
                    reach: Reach::default(),
                    context: 0,
            limits: crate::user::find::Find::default().limits(None),
                    ignore: ignore.clone(),
                    include: String::new(),
                    only: None,
                    open: Default::default(),
                    generation: 1,
                    asked: Arc::downgrade(&asked),
                    resume,
                });
                let mut found = 0;
                loop {
                    match rx.recv_timeout(Duration::from_secs(60)).expect("an answer") {
                        Action::SearchResults { files, done, .. } => {
                            found += files.len();
                            if done { break }
                        }
                        Action::SearchPaused { .. } => _go.send(true).unwrap(),
                        _ => {}
                    }
                }
                say(&format!("find in files {query}"), began.elapsed(), found);
            }
        }
        let asks = crate::workers::anything::spawn(workers.actions.clone(), vec![root], ignore);
        for (at, name) in ["main.rs", "m", "ma", "mai", "main.rs"].into_iter().enumerate() {
            let began = std::time::Instant::now();
            asks.send((at as u64 + 1, name.into())).unwrap();
            loop {
                match rx.recv_timeout(Duration::from_secs(60)).expect("an answer") {
                    Action::FilesNamed { generation, paths, done: true } if generation == at as u64 + 1 => {
                        say(&format!("go to anything {name}"), began.elapsed(), paths.len());
                        break;
                    }
                    _ => {}
                }
            }
        }
        let text = "    let value = something(argument, other);\n".repeat(400_000);
        let rope = Rope::from_str(&text);
        for query in ["zzqq", "other"] {
            let needle = crate::state::needle::Pattern::new(query, Default::default(), "").unwrap();
            let began = std::time::Instant::now();
            let found = needle.find_in(&rope, 0, rope.len_chars(), 100_000).len();
            say(&format!("find {query} in {} MB", text.len() >> 20), began.elapsed(), found);
        }
        for apart in [10, 2] {
            let before: Vec<String> = (0..20_000).map(|n| format!("  line {n};\n")).collect();
            let after: String = before
                .iter()
                .enumerate()
                .map(|(n, line)| if n % apart == 1 { line.trim_start() } else { line.as_str() })
                .collect();
            let before = before.concat();
            let began = std::time::Instant::now();
            let found = crate::workers::format::splices(&before, &after).len();
            say(&format!("format diff, 20000 lines, 1 in {apart}"), began.elapsed(), found);
        }
        if let Some(peak) = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| status.lines().find(|line| line.starts_with("VmHWM:")).map(str::to_string))
        {
            println!("{peak}");
        }
    }
    use crate::state::paths::Spec;

    fn spec(text: &str) -> Spec {
        Spec { text: text.into(), line: None, col: None }
    }

    /// The four ways a name in the text turns into a file on disk: as written,
    /// relative to the file the caret is in, spelled from the project root with
    /// a leading slash, and an import with the suffix left off.
    #[test]
    fn a_name_in_the_text_finds_the_file_it_means() {
        let root = crate::testing::temp_path("te-resolve");
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(root.join("src/ui")).unwrap();
        std::fs::create_dir_all(root.join("src/lib/deep")).unwrap();
        std::fs::write(root.join("src/ui/view.js"), "").unwrap();
        std::fs::write(root.join("src/lib/util.ts"), "").unwrap();
        std::fs::write(root.join("src/lib/deep/index.ts"), "").unwrap();
        std::fs::write(root.join("README.md"), "").unwrap();

        // Beside the file first, then the roots: the caret is in `src/ui`.
        let bases = vec![root.join("src/ui"), root.clone()];
        let exts: Vec<String> = [".ts", ".js"].iter().map(|e| e.to_string()).collect();
        let at = |text: &str| find(&spec(text), &bases, &exts);

        // Relative to the file, exactly as written.
        assert_eq!(at("./view.js").map(|r| r.0), Some(root.join("src/ui/./view.js")));
        assert_eq!(at("../lib/util.ts").map(|r| r.0), Some(root.join("src/ui/../lib/util.ts")));
        // Spelled from the project root, leading slash and all.
        assert_eq!(at("/README.md").map(|r| r.0), Some(root.join("README.md")));
        // An import with no suffix, and one that means a folder's index file.
        assert_eq!(at("../lib/util").map(|r| r.0), Some(root.join("src/ui/../lib/util.ts")));
        assert_eq!(
            at("../lib/deep").map(|r| r.0),
            Some(root.join("src/ui/../lib/deep"))
        );
        // A folder says so, so the caller can reveal it instead of opening it.
        assert_eq!(at("../lib/deep").map(|r| r.1), Some(true));
        // Nothing of the kind.
        assert_eq!(at("nowhere/at/all.js"), None);
        // A name that already has a suffix is not hunted for with another one.
        assert_eq!(at("util.md"), None);

        let _ = delete::dir_all(&root);
    }

    /// A name is asked for in the readings the caller ranked, and the first one
    /// that is really there answers. The whole line goes first because a listed
    /// path is usually a whole line; the part that was selected is what a line
    /// of code comes down to, and is what the miss is reported as.
    #[test]
    fn the_first_reading_that_is_really_there_wins() {
        let root = crate::testing::temp_path("te-resolve");
        let _ = delete::dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("util.js"), "").unwrap();
        let bases = vec![root.clone()];

        // The whole line is the file: the fallback is never looked at.
        let action = resolved(vec![vec![spec("util.js"), spec("util")]], &bases, &[]);
        let Action::PathsResolved { found, missed } = action else { panic!("resolved") };
        assert_eq!(found.iter().map(|f| f.path.clone()).collect::<Vec<_>>(), vec![root.join("util.js")]);
        assert!(missed.is_empty());

        // The whole line is a line of code, and the selection inside it is the
        // file. Same group, second reading.
        let action = resolved(
            vec![vec![spec("import x from util.js"), spec("util.js")]],
            &bases,
            &[],
        );
        let Action::PathsResolved { found, missed } = action else { panic!("resolved") };
        assert_eq!(found.len(), 1);
        assert!(missed.is_empty());

        // Neither is there: the miss is what the user pointed at.
        let action = resolved(vec![vec![spec("a line of prose"), spec("prose")]], &bases, &[]);
        let Action::PathsResolved { found, missed } = action else { panic!("resolved") };
        assert!(found.is_empty());
        assert_eq!(missed, vec!["prose".to_string()]);

        let _ = delete::dir_all(&root);
    }

    /// A type only the comment names is found there, before one further down
    /// that is another declaration's; what the comment says in prose is not it.
    #[test]
    fn a_word_is_looked_for_in_the_comment_above_too() {
        let around = Around {
            above: "let a\n/**\n * A Type for T.\n *\n * @template {é.Type} T\n */\n".into(),
            from: "export const ref = () => call()\n/** @param {Type} T */\nlet Other\n".into(),
        };
        let place = |word: &str| around.place_of(16, 13, word);
        assert_eq!(place("Type"), Some((14, 16)));
        assert_eq!(place("T"), Some((14, 22)));
        assert_eq!(place("ref"), Some((16, 13)));
        assert_eq!(place("Other"), Some((18, 4)));
        assert_eq!(place("prose"), None);
    }

    /// The word in a declaration is the word, not a run inside a longer name —
    /// and the column is counted the way a language server counts, in UTF-16.
    #[test]
    fn a_word_in_a_declaration_is_a_whole_word() {
        let window = "class DOMElementList {}\ninterface DOMElement {\n";
        assert_eq!(word_place(window, "DOMElement"), Some((1, 10)));
        assert_eq!(word_place(window, "DOMElementList"), Some((0, 6)));
        assert_eq!(word_place(window, "Element"), None);
        assert_eq!(word_place(window, "nothing"), None);
        // An emoji is two of the units a server counts in, and the column
        // after it says so.
        assert_eq!(word_place("// 🙂 fn thing()", "thing"), Some((0, 9)));
    }

    #[test]
    fn the_text_above_a_place_stops_at_it() {
        let path = crate::testing::temp_path("above.js");
        std::fs::write(&path, "one\n/** é */ let 😀name = 1\nthree\n").unwrap();
        assert_eq!(read_around(&path, 1).unwrap().up_to(15), "one\n/** é */ let 😀");
        assert!(read_around(&path, 9).is_none());
        crate::workers::delete::file(&path).unwrap();
    }

    #[test]
    fn a_name_is_found_where_it_is_declared() {
        let lib = "/// Promise\ninterface PromiseLike<T> {\n    type Promise;\n}\ninterface Promise<T> {}\ndeclare var Map: MapConstructor;\nexport declare function run(): void;\n";
        assert_eq!(declared_in(lib, "Promise"), Some((4, 10)));
        assert_eq!(declared_in(lib, "Map"), Some((5, 12)));
        assert_eq!(declared_in(lib, "run"), Some((6, 24)));
        assert_eq!(declared_in(lib, "MapConstructor"), None);
        assert_eq!(declared_in("declare namespace Intl {\n", "Intl"), Some((0, 18)));
    }

    /// What could not be written or taken away is not a row that says done.
    #[test]
    fn what_fails_on_disk_ends_its_row_as_failed() {
        let folder = crate::testing::temp_path("te-failed-rows");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("file"), "").unwrap();
        let under_a_file = folder.join("file/inside");
        let (actions, rx) = crossbeam_channel::unbounded();
        // The first: the drop after it is of a row that has gone.
        let ended = || rx.try_iter().find_map(|action| match action {
            Action::Task { step: crate::state::progress::Step::Finished(ended), .. } => Some(ended),
            _ => None,
        }).flatten();

        let mut lanes = Lanes::new("a disk", |_, at| format!("Saving at {}", at.display()), actions.clone(), run_io, Turns::default());
        let text = Rope::from_str("text");
        lanes.send(folder.clone(), FsRequest::WriteFile { save: 1, path: under_a_file.clone(), text, encoding: None });
        let load = lanes.lanes[&folder].load.clone();
        while load.get().0 > 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(matches!(ended(), Some(Ended::Failed(why)) if why.starts_with("save ")));

        let cancel = Arc::new(AtomicBool::new(false));
        let task = Work::new("Deleting").start(&actions);
        bulk(FsRequest::Remove { paths: vec![under_a_file], permanent: true }, task, cancel, &actions, &[]);
        assert!(matches!(ended(), Some(Ended::Failed(why)) if why.starts_with("delete ")));
        let _ = delete::dir_all(&folder);
    }
}
