//! What there is in place of a watcher on Windows, on a disk other machines
//! write on, and once the system has no more watches: the folders on screen and
//! the files that are open, looked at over and over.
//!
//! On a Mac there is a watcher, and it only says where to look: it tells of a
//! name that something happened to it once, not what, nor which name became which.
//!
//! A watcher on Windows keeps each folder it watches open, and Windows renames no
//! folder with something open beneath it: showing `a/b` in the sidebar would
//! keep everybody, the file manager included, from renaming `a`. Watching the
//! whole drive is the only watch without that, and it is a recursive one.

mod disk;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::workers::fs::both;
use crate::workers::lsp::Touch;
#[cfg(windows)]
pub use disk::has_other_names;
pub use disk::Id;
use disk::{Listing, Stamp};

/// Which file is at `path`, where the disk can say so for good.
pub fn id_of(path: &std::path::Path) -> Option<Id> {
    disk::stamp(path).ok()?.id
}

/// How long after a round the next one is, with the user here and away.
const HERE: Duration = Duration::from_secs(1);
const AWAY: Duration = Duration::from_secs(5);
/// How long what was done to a file is given to be all of it, by whoever looks and
/// by a watcher: a save may put the old text aside and only then write the new.
pub const SETTLES: Duration = Duration::from_millis(100);
/// How many times what a round took is rested after it, so that a slow disk or
/// a huge folder is asked less often rather than all the time.
const REST: u32 = 20;
/// And no longer than this, however slow it was, or however long a program of
/// ours that nothing is looked at for goes on.
const LONGEST: Duration = Duration::from_secs(30);

/// Whether `to` is what Windows calls the file at `path` for the instant it is
/// being replaced: `ReplaceFileW`, which many programs save with, ourselves too.
fn is_put_aside(path: &Path, to: &Path) -> bool {
    let name = |path: &Path| path.file_name().map(|name| name.to_string_lossy().into_owned());
    let (Some(old), Some(new)) = (name(path), name(to)) else { return false };
    let number = new.strip_prefix(&old).and_then(|rest| rest.strip_prefix("~RF")?.strip_suffix(".TMP"));
    path.parent() == to.parent() && number.is_some_and(|number| !number.is_empty() && number.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Whether a folder not looked at whole is looked at for this.
fn is_followed(name: &std::ffi::OsStr, is_dir: bool) -> bool {
    is_dir || crate::workers::fs::says_of_a_project(name)
}

fn list(dir: &Path, is_whole: bool) -> std::io::Result<Listing> {
    disk::list(dir, |name, is_dir| is_whole || is_followed(name, is_dir))
}

/// What a round came to.
#[derive(Default, Debug, PartialEq)]
pub struct Changes {
    /// What is the same file under another name, as its old name and its new,
    /// each as it is once those before it are done.
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub touched: BTreeMap<PathBuf, Touch>,
}

impl Changes {
    fn touch(&mut self, path: PathBuf, touch: Touch) {
        let now = self.touched.get(&path).map_or(touch, |first| both(*first, touch));
        self.touched.insert(path, now);
    }
}

/// One thing to look at.
enum Look {
    Folder(PathBuf),
    File(PathBuf),
}

/// One round over everything wanted, a step at a time.
struct Round {
    left: Vec<Look>,
    changes: Changes,
    /// What is not where it was, and what is where nothing or another was.
    gone: BTreeMap<PathBuf, Stamp>,
    came: HashMap<Id, PathBuf>,
    /// Whether the folders have been gone over a second time.
    again: bool,
    /// Until when an open file that seems renamed is given to settle.
    settles: Option<Instant>,
    took: Duration,
}

/// What is looked at on one disk, and what each was when last seen. `None` is
/// what was looked for and is not there.
pub struct Checker {
    folders: HashMap<PathBuf, Option<Listing>>,
    /// Those of `folders` looked at for all that is in them, and not only for
    /// what says of a project and the folders.
    whole: HashSet<PathBuf>,
    files: HashMap<PathBuf, Option<Stamp>>,
    round: Option<Round>,
    /// `Round::came` of the round before: a folder looked at after a move and
    /// one looked at before it say so in two rounds.
    came: HashMap<Id, PathBuf>,
    /// The open files said to have moved, under the name they are not wanted by
    /// yet: the one they still are, and what each was when last seen.
    followed: HashMap<PathBuf, (PathBuf, Stamp)>,
    next: Instant,
    /// Whether to look again after the round there is.
    is_hurried: bool,
    /// Until when nothing is looked at, if a program of ours is running.
    paused: Option<Instant>,
    is_away: bool,
    /// Where a watcher says to look, when there is one.
    told: Option<Told>,
}

/// What has happened since the last round, as a watcher tells it.
#[derive(Default)]
struct Told {
    names: HashSet<PathBuf>,
    /// It lost track: anything may have.
    anything: bool,
}

impl Told {
    fn is_empty(&self) -> bool {
        self.names.is_empty() && !self.anything
    }
}

impl Default for Checker {
    fn default() -> Checker {
        Checker {
            folders: HashMap::new(),
            whole: HashSet::new(),
            files: HashMap::new(),
            round: None,
            came: HashMap::new(),
            followed: HashMap::new(),
            next: Instant::now(),
            is_hurried: false,
            paused: None,
            is_away: false,
            told: None,
        }
    }
}

impl Checker {
    /// One that looks only where a watcher tells it to.
    pub fn told() -> Checker {
        Checker { told: Some(Told::default()), ..Checker::default() }
    }

    pub fn is_told(&self) -> bool {
        self.told.is_some()
    }

    /// Something happened to these.
    pub fn tell(&mut self, names: HashSet<PathBuf>) {
        if let Some(told) = &mut self.told {
            told.names.extend(names);
        }
    }

    /// Nobody tells it any more.
    pub fn look_by_itself(&mut self) {
        self.told = None;
        self.hurry();
    }

    /// Look at these and nothing else: each of `whole` for all that is in it,
    /// each of `marks` for what says of a project, and each of `files` for itself. What is new is looked at now, so that
    /// what is read after this is never older than what it is compared with. But
    /// for a file that was followed here, which may have moved on since.
    pub fn want(&mut self, whole: &HashSet<PathBuf>, marks: &HashSet<PathBuf>, files: &HashSet<PathBuf>) {
        let was_idle = self.is_idle();
        self.folders.retain(|path, _| whole.contains(path) || marks.contains(path));
        self.files.retain(|path, _| files.contains(path));
        for path in whole.union(marks) {
            let is_whole = whole.contains(path);
            match self.folders.get_mut(path) {
                None => _ = self.folders.insert(path.clone(), list(path, is_whole).ok()),
                Some(Some(was)) if is_whole && !self.whole.contains(path) => {
                    // What was followed stays as it was seen, the rest is as it is now.
                    for (name, stamp) in list(path, true).into_iter().flat_map(|now| now.entries).filter(|(name, stamp)| !is_followed(name, stamp.is_dir)) {
                        was.entries.entry(name).or_insert(stamp);
                    }
                }
                Some(Some(was)) if !is_whole && self.whole.contains(path) => was.entries.retain(|name, stamp| is_followed(name, stamp.is_dir)),
                Some(_) => {}
            }
        }
        self.whole.clone_from(whole);
        for path in files {
            if self.files.contains_key(path) {
                continue;
            }
            let followed = self.followed.remove(path).map(|(_, was)| was);
            // In this round, whose end forgets what came before it.
            if let (Some(_), Some(round)) = (followed, &mut self.round) {
                round.left.push(Look::File(path.clone()));
            }
            self.files.insert(path.clone(), followed.or_else(|| disk::stamp(path).ok()));
        }
        self.followed.retain(|_, (from, _)| files.contains(from));
        if was_idle {
            self.next = Instant::now() + self.rest(Duration::ZERO);
        }
    }

    /// Whether the user is in one of the windows. Somebody back from a terminal
    /// is shown what they did there at once.
    pub fn attend(&mut self, here: bool) {
        self.is_away = !here;
        if here && !self.is_told() {
            self.hurry();
        }
    }

    /// Start the next round now, or as soon as the one there is ends: it may
    /// have been past what has changed.
    pub fn hurry(&mut self) {
        self.next = Instant::now();
        if let Some(told) = &mut self.told {
            told.anything = true;
        }
        self.is_hurried = self.round.is_some();
    }

    /// Leave the disk alone, a round half done included: what is looked at is
    /// open for a moment, and a program at work may want to rename above it.
    pub fn pause(&mut self) {
        self.paused.get_or_insert_with(|| Instant::now() + LONGEST);
    }

    /// See what was done meanwhile.
    pub fn resume(&mut self) {
        self.paused = None;
        self.hurry();
    }

    /// When there is something to do next, if ever.
    pub fn due(&self) -> Option<Instant> {
        let due = match self.round {
            Some(ref round) => Some(round.settles.filter(|_| round.left.is_empty()).unwrap_or_else(Instant::now)),
            None if let Some(told) = &self.told => (!told.is_empty()).then(Instant::now),
            None => (!self.is_idle()).then_some(self.next),
        };
        due.map(|due| self.paused.map_or(due, |until| due.max(until)))
    }

    /// Whether a round has been started and not finished.
    pub fn is_going(&self) -> bool {
        self.round.is_some()
    }

    fn is_idle(&self) -> bool {
        self.folders.is_empty() && self.files.is_empty()
    }

    fn rest(&self, took: Duration) -> Duration {
        let least = if self.is_away { AWAY } else { HERE };
        (took * REST).clamp(least, LONGEST)
    }

    /// Look at one thing. Answers at the end of a round, when it came to
    /// anything: whether something moved is not known before.
    pub fn step(&mut self) -> Option<Changes> {
        let started = Instant::now();
        let mut round = self.round.take().unwrap_or_else(|| self.start());
        let is_over = match round.left.pop() {
            Some(look) => {
                self.look(look, &mut round);
                false
            }
            None => self.pair(&mut round),
        };
        round.took += started.elapsed();
        if !is_over {
            self.round = Some(round);
            return None;
        }
        self.next = Instant::now();
        if !std::mem::take(&mut self.is_hurried) {
            self.next += self.rest(round.took);
        }
        if self.paused.is_some() {
            self.paused = Some(Instant::now() + LONGEST);
        }
        self.follow(&round);
        if self.followed.is_empty() {
            self.came = round.came;
        } else {
            self.came.extend(round.came);
        }
        (round.changes != Changes::default()).then_some(round.changes)
    }

    /// `dir` is about to be read for somebody. What it is compared with from then
    /// on must not be older, or what came and went since is never seen to go.
    pub fn catch_up(&mut self, dir: &Path) {
        let is_going = self.is_going();
        let mut round = self.round.take().unwrap_or_else(|| Round::over(Vec::new()));
        self.look(Look::Folder(dir.to_path_buf()), &mut round);
        if !is_going {
            if round.changes == Changes::default() {
                return;
            }
            round.left = self.start().left;
        }
        self.round = Some(round);
    }

    fn start(&mut self) -> Round {
        let told = self.told.as_mut().map(std::mem::take).filter(|told| !told.anything);
        // A name is in the folder it is in, and everything below it went where it did.
        let is_wanted = |path: &Path| {
            told.as_ref().is_none_or(|told| path.ancestors().any(|above| told.names.contains(above)) || told.names.iter().any(|name| name.parent() == Some(path)))
        };
        // Every open file: one made and renamed in a moment is told of under its
        // last name only, wherever that is.
        let files = self.files.keys().cloned().map(Look::File);
        Round::over(files.chain(self.folders.keys().filter(|path| is_wanted(path)).cloned().map(Look::Folder)).collect())
    }

    fn every_folder(&self) -> impl Iterator<Item = Look> + '_ {
        self.folders.keys().cloned().map(Look::Folder)
    }

    /// Nobody may want it any more, since the round began.
    fn look(&mut self, look: Look, round: &mut Round) {
        match look {
            Look::Folder(dir) => {
                let Some(was) = self.folders.get_mut(&dir) else { return };
                let Some(now) = answered(list(&dir, self.whole.contains(&dir))) else { return };
                let stamp = |listing: &Listing| Stamp::of_folder(listing.id);
                round.compare(&dir, was.as_ref().map(stamp), now.as_ref().map(stamp));
                if let (Some(was), Some(now)) = (&*was, &now) {
                    round.compare_entries(&dir, &was.entries, &now.entries);
                }
                *was = now;
            }
            Look::File(path) => {
                let Some(was) = self.files.get_mut(&path) else { return };
                let Some(now) = answered(disk::stamp(&path)) else { return };
                round.compare(&path, *was, now);
                *was = now;
            }
        }
    }

    /// Find what is gone under its new name: in the folders looked at, and for
    /// an open file wherever on the disk it is. Answers whether the round is
    /// over, which it is not while what is gone may have turned up in a folder
    /// after that one was looked at.
    fn pair(&mut self, round: &mut Round) -> bool {
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut folders: HashMap<&Path, PathBuf> = HashMap::new();
        let (mut is_lost, mut is_renamed) = (false, false);
        // In their order, so a folder is before what was in it, which went with
        // it unless it went somewhere of its own.
        for (path, was) in &round.gone {
            let is_open = self.files.contains_key(path) && !was.is_dir;
            let taken = path.ancestors().skip(1).find_map(|above| Some(folders.get(above)?.join(path.strip_prefix(above).ok()?)));
            if taken.as_ref().is_some_and(|taken| !is_open || disk::stamp(taken).is_ok_and(|now| now.id == was.id)) {
                continue;
            }
            let Some(id) = was.id else { continue };
            let listed = [&round.came, &self.came].into_iter().find_map(|came| came.get(&id)).filter(|to| self.is_at(to, id));
            let found = match listed {
                Some(to) => Some(to.clone()),
                None if is_open && !was.is_linked => disk::where_is(id, path),
                None => None,
            };
            // Another file under its name is a save that put the old text aside.
            // The same one is a name that differs in its capitals.
            let is_free = || answered(disk::stamp(path)).is_some_and(|now| now.is_none_or(|now| now.id == Some(id)));
            match found.filter(|to| to != path && !is_put_aside(path, to) && is_free()) {
                Some(to) => {
                    is_renamed |= is_open;
                    round.changes.touched.entry(to.clone()).or_insert(Touch::Created);
                    if was.is_dir {
                        folders.insert(path, to.clone());
                    }
                    // Whoever hears of the folder first has it there by then.
                    moved.push((taken.unwrap_or_else(|| path.clone()), to));
                }
                None => is_lost |= is_open || self.folders.contains_key(path),
            }
        }
        if is_lost && !round.again {
            round.again = true;
            round.left = self.every_folder().collect();
            return false;
        }
        if is_renamed && round.settles.is_none() {
            round.settles = Some(Instant::now() + SETTLES);
            return false;
        }
        // A folder looked at before the move still has it, and would say it again.
        for (from, _) in &moved {
            if let Some(Some(listing)) = from.parent().and_then(|dir| self.folders.get_mut(dir))
                && let Some(name) = from.file_name()
            {
                listing.entries.remove(name);
            }
        }
        round.changes.moved = moved;
        true
    }

    /// Remember what the open files were that a round says have moved, until
    /// they are wanted under the names it gives them.
    fn follow(&mut self, round: &Round) {
        for (path, seen) in &self.files {
            let Some(was) = round.gone.get(path).copied().or(*seen) else { continue };
            let now = round.changes.moved.iter().fold(path.clone(), |now, (from, to)| match now.strip_prefix(from) {
                Ok(rest) if rest == Path::new("") => to.clone(),
                Ok(rest) => to.join(rest),
                Err(_) => now,
            });
            if now != *path {
                self.followed.insert(now, (path.clone(), was));
            }
        }
    }

    /// Whether what was last seen at `path` is `id`.
    fn is_at(&self, path: &Path, id: Id) -> bool {
        let listing = path.parent().and_then(|dir| self.folders.get(dir)?.as_ref());
        listing.zip(path.file_name()).and_then(|(listing, name)| listing.entries.get(name)).is_some_and(|stamp| stamp.id == Some(id))
    }
}

impl Round {
    fn over(left: Vec<Look>) -> Round {
        Round { left, changes: Changes::default(), gone: BTreeMap::new(), came: HashMap::new(), again: false, settles: None, took: Duration::ZERO }
    }

    /// The same path, before and now.
    fn compare(&mut self, path: &Path, was: Option<Stamp>, now: Option<Stamp>) {
        if was == now {
            return;
        }
        let is_another = was.and_then(|was| was.id) != now.and_then(|now| now.id);
        if let Some(id) = now.and_then(|now| now.id)
            && is_another
        {
            self.came.insert(id, path.to_path_buf());
        }
        let touch = match (was, now) {
            (Some(was), None) => {
                self.gone.insert(path.to_path_buf(), was);
                Touch::Deleted
            }
            (None, _) => Touch::Created,
            _ => Touch::Changed,
        };
        self.changes.touch(path.to_path_buf(), touch);
    }

    fn compare_entries(&mut self, dir: &Path, was: &HashMap<OsString, Stamp>, now: &HashMap<OsString, Stamp>) {
        for (name, stamp) in was {
            let after = now.get(name);
            if after != Some(stamp) {
                self.compare(&dir.join(name), Some(*stamp), after.copied());
            }
        }
        for (name, stamp) in now {
            if !was.contains_key(name) {
                self.compare(&dir.join(name), None, Some(*stamp));
            }
        }
    }
}

/// What the disk said: something, or that nothing is there. `None` when it
/// could not say, which is not news of the file.
fn answered<T>(asked: std::io::Result<T>) -> Option<Option<T>> {
    match asked {
        Ok(found) => Some(Some(found)),
        Err(error) if disk::is_missing(&error) => Some(None),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests;
