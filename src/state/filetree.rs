//! File tree state. Directories are listed lazily, one level per expand, on the
//! fs worker — the UI thread never touches the filesystem.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsEntry {
    pub path: PathBuf,
    pub name: String,
    /// What it *behaves* like: a link to a directory is a directory, and opens
    /// like one. `is_link` says how you got there, not what you got.
    pub is_dir: bool,
    pub is_link: bool,
}

/// How a folder is listed. The default is what the settings start as.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub by: crate::user::settings::TreeOrder,
    /// Folders are among the files, not before them.
    pub is_mixed: bool,
    /// `image10` before `image2`.
    pub is_by_digit: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirListing {
    /// Shared with the rows drawn from them, which are laid out again whenever
    /// a folder opens or one of them changes.
    pub entries: Vec<Arc<FsEntry>>,
    /// Whether the directory is itself a link, for a root: no listing holds one.
    pub is_link: bool,
    pub error: Option<Unlisted>,
}

impl DirListing {
    pub fn is_missing(&self) -> bool {
        self.error == Some(Unlisted::Missing)
    }
}

/// Why a directory could not be listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unlisted {
    Missing,
    Refused(String),
}

impl std::fmt::Display for Unlisted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unlisted::Missing => f.write_str("This folder is not on the disk"),
            Unlisted::Refused(why) => f.write_str(why),
        }
    }
}

/// What a click does to the selection. The three gestures every file manager
/// has: click replaces, ctrl-click adds or removes one, shift-click takes the
/// run from wherever the last one landed.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum SelectMode {
    Replace,
    Toggle,
    Range,
}

/// How many entries all the listings together may hold before the ones nobody
/// is showing are let go — see [`TreeCache::prune`].
///
/// Around 200 bytes an entry, measured over a tree of long paths, so this is
/// four megabytes of directories the user is no longer looking at. A tree that
/// really is on screen is never pruned however big it is: what is shown is
/// kept whatever this says.
const MAX_KEPT: usize = 20_000;

/// What the disk said, shared by every window.
///
/// One listing per directory and one watch per directory, however many windows
/// happen to be showing it: the listings are a cache of the same disk, and a
/// second copy would be a second watch on every folder for no gain. What each
/// window owns is the *shape* it is showing — which roots, which of them are
/// open, what is selected — and that is `FileTree`, which lives in `Window`.
#[derive(Default)]
pub struct TreeCache {
    listings: HashMap<PathBuf, Arc<DirListing>>,
    /// Directories the *user* is waiting on: a folder opened with nothing to
    /// show yet, which is what puts a spinner on the row. Not the same
    /// question as whether a listing is in flight — a relist behind rows that
    /// are already on screen is nobody's business — so it is not the same set.
    loading: HashSet<PathBuf>,
    /// One listing per directory at a time, and one more if the disk moved
    /// while it was out ([`AppState::list_dir`]).
    ///
    /// Without this a burst of watcher events was a listing dispatched per
    /// event: several snapshots of one directory in flight at once, landing in
    /// whatever order the worker finished them in, and the *oldest* of them
    /// could be the one left in `listings`. A tree quietly showing a directory
    /// as it was two events ago is exactly the staleness the version guards
    /// elsewhere exist to prevent, and a listing carries no version to check.
    inflight: HashSet<PathBuf>,
    /// Directories that changed while their listing was out. Redispatched once
    /// when it lands — never queued, so a directory being written to in a loop
    /// costs one listing in flight and one waiting, whatever the event rate.
    dirty: HashSet<PathBuf>,
    /// Bumped by everything the flattened rows are made of. The rows a window
    /// shows are derived from this and from that window's own `FileTree`, and
    /// they are rebuilt when one of the two moves rather than every frame.
    rev: u64,
    /// What the listings are asked in.
    pub order: Order,
}

impl TreeCache {
    /// What the disk said about one directory, or nothing if it has never been
    /// listed.
    pub fn listing(&self, dir: &Path) -> Option<&Arc<DirListing>> {
        self.listings.get(dir)
    }

    /// Whether there is anything to show for it at all — which is the
    /// difference between opening a folder onto its rows and opening it onto a
    /// spinner.
    pub fn has_listing(&self, dir: &Path) -> bool {
        self.listings.contains_key(dir)
    }

    /// Whether anything at all is being waited on.
    pub fn nothing_loading(&self) -> bool {
        self.loading.is_empty()
    }

    /// Put a spinner on a row: it has been opened and there is nothing to draw
    /// in it yet.
    pub fn waiting(&mut self, dir: &Path) {
        if self.loading.insert(dir.to_path_buf()) {
            self.rev += 1;
        }
    }

    /// What the disk says now. The spinner comes off, the listing in flight is
    /// no longer in flight, and whether anything changed underneath it while
    /// it was out is the caller's to act on — see [`TreeCache::went_stale`].
    pub fn listed(&mut self, dir: PathBuf, listing: DirListing) {
        // The spinner coming off is a change of shape; the listing itself is
        // only one when it says something different. A watcher fires for every
        // file a build writes, and most of those listings are the directory
        // exactly as it already was — one pass over the entries of one folder
        // says so, and saves flattening every row of every window that shows
        // it.
        let moved = self.loading.remove(&dir) || self.listings.get(&dir).is_none_or(|was| **was != listing);
        self.inflight.remove(&dir);
        self.listings.insert(dir, Arc::new(listing));
        self.rev += moved as u64;
    }

    /// Claim the one listing this directory is allowed to have out. `false`
    /// means one is already out and this one has been remembered instead.
    pub fn claim(&mut self, dir: &Path) -> bool {
        if self.inflight.insert(dir.to_path_buf()) {
            return true;
        }
        self.dirty.insert(dir.to_path_buf());
        false
    }

    /// Did the directory move while its listing was out? Takes the mark: one
    /// redispatch, however many events there were.
    pub fn went_stale(&mut self, dir: &Path) -> bool {
        self.dirty.remove(dir)
    }

    /// Let go of the listings for directories no window is showing.
    ///
    /// A listing is kept after its folder is collapsed on purpose: reopening
    /// it then draws the rows this frame instead of spinning while the disk
    /// answers. But nothing ever gave one back, so the cache was the whole
    /// history of what had been opened since start — a `node_modules` browsed
    /// once is 50,000 entries and **9.5 MB** for the rest of the session,
    /// measured, and there is no end to it. That is the first hard rule
    /// backwards: the cost was proportional to what had been looked at, not to
    /// what is on screen.
    ///
    /// So the instant reopen is kept while it is cheap, and paid for out of a
    /// budget: past [`MAX_KEPT`] entries in total, everything nothing needs
    /// goes. `keep` is sorted and deduplicated, and is every directory visible
    /// in any window — which is what [`FileTree::visible_dirs`] answers and
    /// what the watches are computed from — plus what a selection is filed
    /// under, since a pick outlives its folder being collapsed and the
    /// question asked about it is answered out of the parent's listing. A
    /// directory named there keeps its listing, and so do the ancestors of a
    /// visible one, since a directory is only on screen when every folder
    /// above it is open.
    ///
    /// Nothing is lost: a directory whose listing has gone is listed again
    /// when it is next expanded, exactly as it was the first time.
    pub fn prune(&mut self, keep: &[PathBuf]) {
        // One length per listing, not one per entry: bounded by the folders
        // that have been opened, and only on a frame where the tree changed
        // shape at all.
        let held: usize = self.listings.values().map(|l| l.entries.len()).sum();
        if held <= MAX_KEPT {
            return;
        }
        let before = self.listings.len();
        self.listings
            .retain(|dir, _| keep.binary_search(dir).is_ok() || self.inflight.contains(dir));
        // The rows themselves have not moved — what went is what nothing was
        // drawing — but a listing gone is a listing `is_dir` can no longer
        // answer from, so anything derived from this cache is rebuilt.
        self.rev += (self.listings.len() != before) as u64;
    }

    /// Everything filed under a path that is gone. The listings and the
    /// spinners; anything in flight for it will be dropped when it lands,
    /// because nothing under a path that no longer exists has a row to draw.
    pub fn forget_under(&mut self, prefix: &Path) {
        self.loading.retain(|dir| !dir.starts_with(prefix));
        self.listings.retain(|dir, _| !dir.starts_with(prefix));
        self.rev += 1;
    }

    /// What the rows a window shows were flattened from, together with that
    /// window's own [`FileTree`] revision.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// Whether this path is a folder, according to what the disk has already
    /// said — never by asking it again. The listing that holds the row is the
    /// listing that put the row on screen, so a path the user can point at is
    /// a path this can answer for.
    ///
    /// One listing scanned, and only when the parent's is in hand: the cost is
    /// the size of one open folder, not of the project.
    pub fn is_dir(&self, path: &Path) -> bool {
        self.is_listed_dir(path).unwrap_or(false)
    }

    /// The same, or `None` for a path no listing says anything about.
    pub fn is_listed_dir(&self, path: &Path) -> Option<bool> {
        if self.listings.contains_key(path) {
            return Some(true);
        }
        let listing = self.listings.get(path.parent()?)?;
        listing.entries.iter().find(|entry| entry.path == path).map(|entry| entry.is_dir)
    }
}

/// One window's view of the tree: which folders it shows, which are open, and
/// what is picked. Per window, like the tabs and the sidebar's shape — two
/// windows are two places you are working, and one of them expanding a folder
/// is not the other one saying anything.
#[derive(Default, Clone)]
pub struct FileTree {
    /// Every folder the sidebar shows at the top level, in the order they were
    /// added — the folder opened first, then whatever the user promoted or a locate
    /// had to reach for. They are roots side by side rather than one tree with
    /// guests, so one flatten and one virtualized list still covers the screen.
    ///
    /// Private, like `expanded`, because the rows are derived from both: a
    /// write that went round `rev` would leave the sidebar drawing a shape
    /// that is no longer the one it is showing.
    roots: Vec<PathBuf>,
    /// Which folders are open, *per root*, and what is picked, per root.
    ///
    /// A folder promoted out of a root that is still on screen has a row in
    /// two places, and so does everything under it. They are the same folder
    /// on disk but two things being looked at: opening `src/` under one of
    /// them is not a statement about the other, and the row you clicked is the
    /// one that should look clicked. So neither of these is keyed by a path —
    /// they are keyed by a [`Place`], which is a path *and the root it was
    /// reached through*.
    ///
    /// Kept as a map from root to what is open under it rather than as a set
    /// of pairs, because the question is asked once per row per frame: the
    /// root's own entry is found once on the way into the recursion and every
    /// row under it is one hash of a path with nothing allocated. A set of
    /// pairs would have to build a `Place` — two path clones — for every row
    /// on screen just to ask whether it is open.
    expanded: HashMap<PathBuf, HashSet<PathBuf>>,
    /// What is picked, per root: each list sorted and unique. Sorted because
    /// `Path`'s order is component-wise, which puts a folder immediately
    /// before everything under it — that is what makes both "is this row
    /// selected" a binary search and [`FileTree::targets`] a single pass.
    selected: HashMap<PathBuf, Vec<PathBuf>>,
    /// Where a shift-click measures its run from: the row the last plain or
    /// ctrl-click landed on — the row, so the place and not just the path.
    anchor: Option<Place>,
    /// Where the keyboard is: the row an arrow key moves from, and the row a
    /// letter typed at the tree starts looking from.
    ///
    /// Not the same question as the anchor, which is why it is not the same
    /// field: shift+down has to move the cursor while leaving the end the run
    /// is measured from where it was. Every gesture sets both — a plain click
    /// puts the cursor and the anchor on the row it landed on — so the mouse
    /// and the keyboard are always talking about the same list, and arrowing
    /// after a click carries on from the row that was clicked.
    cursor: Option<Place>,
    /// What the panel has been asked to do about a row, and which row.
    ///
    /// One field for every "the state wants something of the screen", because
    /// they are one thing: the request is made where the row may not exist yet
    /// — the folders holding it are still being listed — so it stands until the
    /// panel fills it and says so ([`crate::state::Action::TreeAskDone`]), or
    /// until nothing is left to list and the row is simply not there. Kept
    /// apart, they were three fields, three clearing actions and three places
    /// to remember that the pinned folders cover the top of the list.
    ask: Option<(Ask, PathBuf)>,
    /// Bumped by everything the flattened rows are made of on *this* side —
    /// the roots and what is open under them. What is *picked* is not in it:
    /// arrowing down the tree changes the selection sixty times a second and
    /// changes no row's existence, and the painter asks about the selection
    /// per row anyway.
    rev: u64,
    /// The rows as last flattened, and the two revisions they were flattened
    /// from — this tree's and the shared cache's.
    ///
    /// The list used to be rebuilt on every frame of every window: every
    /// expanded row pushed, a name worked out per root, a hash per row for the
    /// spinner, all of it to draw the dozen rows the sidebar has height for.
    /// It is rebuilt when one of the two revisions moves and read the rest of
    /// the time, which is [`AppState::sync_tree_rows`]'s job — before a pass,
    /// so what is drawn is never a version behind what is open.
    rows: Rows,
    flattened: Option<(u64, u64)>,
}

/// What the panel is being asked for. Both put a row on screen; they disagree
/// about what that is worth moving the list for.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Ask {
    /// Put it in the middle of the list and blink it while the eye arrives: the
    /// user asked *where* a file is (a locate) and has to be able to find the
    /// answer. Locating a file says where it is, it does not pick it, so what
    /// is picked stays as it was, and the end of the blink ends the ask.
    Locate,
    /// Bring it into view with the least scroll that does, and no blink: the
    /// keyboard moved there, and the row it moved to says everything a mark
    /// could. Arrowing down a long list must not jump the list under the hand
    /// every row — it moves only when the row has reached an edge, and the edge
    /// at the top is under the pinned folders standing there.
    Show,
}

/// A row's identity: a path, and the root it was reached through.
///
/// The pair is the identity because the path alone is not one. Promote a
/// folder that lives inside a root you are already showing and it is on screen
/// twice, and so is everything under it; both rows are the same folder, and
/// everything about *looking* at it — open or shut, picked or not — belongs to
/// the row you are looking at rather than to the folder.
///
/// The root is its path rather than its number in the list: the list is the
/// user's to drag around, and a number would mean every reorder rewriting
/// every key it holds.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Place {
    pub root: PathBuf,
    pub path: PathBuf,
}

impl Place {
    pub fn new(root: impl Into<PathBuf>, path: impl Into<PathBuf>) -> Place {
        Place { root: root.into(), path: path.into() }
    }
    /// A root's own row.
    pub fn root(root: impl Into<PathBuf>) -> Place {
        let root = root.into();
        Place { path: root.clone(), root }
    }
}

/// One row of the list, made when it is asked for (`Rows::get`). The entry is
/// shared with the listing it came from, so a row copies no name and no path.
#[derive(Clone, Debug)]
pub struct Row {
    pub entry: Arc<FsEntry>,
    pub depth: usize,
    pub expanded: bool,
    pub loading: bool,
    /// Which root this row was reached through.
    ///
    /// A path is not enough to say which row this is: promote a folder that
    /// lives inside a root you are already showing and it is on screen twice —
    /// once as a root of its own and once where it has always been — and so is
    /// everything under it. Both are the same folder and share everything a
    /// folder has (it is expanded in both places, selected in both places),
    /// but they are two *places in a list*, and anything a place owns —
    /// where it is sliding to, above all — has to be told apart by this.
    pub root: usize,
}

/// The rows under one of them, as they are asked for. Where it is in each folder
/// is kept, so a step costs the step and not the folder.
struct Below<'a> {
    tree: &'a FileTree,
    cache: &'a TreeCache,
    at: Place,
    /// The place among the roots of the one `at` is under.
    root: Option<usize>,
    /// The folders `at` is in, outermost first, and which entry it is in or is.
    inside: Vec<(PathBuf, Option<usize>)>,
}

impl<'a> Below<'a> {
    fn of(tree: &'a FileTree, cache: &'a TreeCache, at: Place) -> Below<'a> {
        let mut inside = Vec::new();
        let mut path = at.path.as_path();
        let mut root = tree.roots.iter().position(|root| *root == at.root);
        while path != at.root {
            let Some(parent) = path.parent() else {
                root = None;
                break;
            };
            let index = cache.listing(parent).and_then(|listing| listing.entries.iter().position(|entry| entry.path == path));
            inside.push((parent.to_path_buf(), index));
            path = parent;
        }
        inside.reverse();
        Below { tree, cache, at, root, inside }
    }
}

impl Iterator for Below<'_> {
    type Item = Place;

    fn next(&mut self) -> Option<Place> {
        // Into it first: the row under an open folder is its first child.
        let first = self.cache.listing(&self.at.path).and_then(|listing| listing.entries.first());
        if let Some(first) = first.filter(|_| self.tree.is_expanded(&self.at.root, &self.at.path)) {
            let folder = std::mem::replace(&mut self.at.path, first.path.clone());
            self.inside.push((folder, Some(0)));
            return Some(self.at.clone());
        }
        // Then along: the next sibling, at whatever level has one.
        while let Some((folder, index)) = self.inside.last_mut() {
            let next = index.map(|index| index + 1);
            if let Some(entry) = next.and_then(|next| self.cache.listing(folder)?.entries.get(next)) {
                *index = next;
                self.at.path = entry.path.clone();
                return Some(self.at.clone());
            }
            self.inside.pop();
        }
        // And off the bottom of this root into the one below it.
        self.root = self.root.map(|root| root + 1);
        self.at = Place::root(self.tree.roots.get(self.root?)?.clone());
        Some(self.at.clone())
    }
}

impl FileTree {
    /// Which row a bare path means, for everything that names one without
    /// having pointed at it: a command, a menu entry, a locate, a session.
    ///
    /// The deepest root that holds it, which is the row nearest to it — the
    /// same rule [`FileTree::ancestors_within_roots`] reveals along, so a
    /// locate opens the folders it then scrolls to. `None` for a path no root
    /// shows, which is not a row at all.
    pub fn place(&self, path: &Path) -> Option<Place> {
        self.roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .map(|root| Place::new(root.clone(), path))
    }

    /// The same, honouring a root the caller already knows — the panel knows
    /// which row was clicked, and that is the row this is about.
    pub fn place_in(&self, root: Option<&Path>, path: &Path) -> Option<Place> {
        match root.filter(|root| path.starts_with(root) && self.is_root(root)) {
            Some(root) => Some(Place::new(root.to_path_buf(), path)),
            None => self.place(path),
        }
    }

    pub fn is_expanded(&self, root: &Path, path: &Path) -> bool {
        self.expanded
            .get(root)
            .is_some_and(|open| open.contains(path))
    }

    /// Open one row. `true` when it was shut, which is what says a listing is
    /// worth asking for.
    pub fn expand(&mut self, place: &Place) -> bool {
        let opened = self
            .expanded
            .entry(place.root.clone())
            .or_default()
            .insert(place.path.clone());
        self.rev += opened as u64;
        opened
    }

    pub fn collapse(&mut self, place: &Place) -> bool {
        let shut = self
            .expanded
            .get_mut(&place.root)
            .is_some_and(|open| open.remove(&place.path));
        self.rev += shut as u64;
        shut
    }

    /// Whether this directory is open *somewhere* the user can see it — the
    /// question a change on disk asks, because the rows to correct are the
    /// rows on screen, wherever they are. One pass over the roots.
    pub fn shows_open(&self, dir: &Path) -> bool {
        self.roots
            .iter()
            .any(|root| self.is_expanded(root, dir) && self.is_shown(root, dir))
    }

    pub fn is_selected(&self, root: &Path, path: &Path) -> bool {
        self.selected
            .get(root)
            .is_some_and(|picked| picked.binary_search_by(|p| p.as_path().cmp(path)).is_ok())
    }

    /// The first picked row's path, in list order — what a command that wants
    /// "the selection" as one place falls back to.
    pub fn first_selected(&self) -> Option<&Path> {
        self.roots
            .iter()
            .find_map(|root| self.selected.get(root)?.first())
            .map(|path| path.as_path())
    }

    pub fn anchor(&self) -> Option<&Place> {
        self.anchor.as_ref()
    }

    /// Every picked row, root by root — for the session, which has to put the
    /// same rows back rather than the same paths.
    pub fn selection(&self) -> Vec<Place> {
        let mut out: Vec<Place> = Vec::new();
        for root in &self.roots {
            if let Some(picked) = self.selected.get(root) {
                out.extend(picked.iter().map(|path| Place::new(root.clone(), path)));
            }
        }
        out
    }

    /// Every open folder, root by root, for the same reason.
    pub fn open_folders(&self) -> Vec<Place> {
        let mut out: Vec<Place> = Vec::new();
        for root in &self.roots {
            if let Some(open) = self.expanded.get(root) {
                let mut under: Vec<&PathBuf> = open.iter().collect();
                // A set has no order and a session file that reshuffles itself
                // every exit is a file nobody can read a diff of.
                under.sort();
                out.extend(under.into_iter().map(|path| Place::new(root.clone(), path)));
            }
        }
        out
    }

    /// Put a selection back, as places. Sorted per root, which is what
    /// `is_selected` and `targets` expect of it.
    pub fn set_selection(&mut self, places: Vec<Place>) {
        self.selected.clear();
        for place in places {
            let picked = self.selected.entry(place.root).or_default();
            if let Err(index) = picked.binary_search_by(|p| p.as_path().cmp(&place.path)) {
                picked.insert(index, place.path);
            }
        }
    }

    pub fn set_anchor(&mut self, place: Option<Place>) {
        self.anchor = place;
    }

    /// Where the keyboard is, if anywhere. `None` until something has been
    /// pointed at — an arrow key then starts at the top of the list rather
    /// than at a row nobody chose.
    /// Ask the panel to put a row on screen. One at a time: a second request
    /// is a newer answer to the same question, and scrolling to the older one
    /// first would only be a list moving twice.
    pub fn ask_for(&mut self, ask: Ask, path: PathBuf) {
        self.ask = Some((ask, path));
    }

    /// What the panel has been asked for, if anything.
    pub fn asked(&self) -> Option<(Ask, &Path)> {
        self.ask.as_ref().map(|(ask, path)| (*ask, path.as_path()))
    }

    /// Filled, or not fillable: either way it is no longer standing.
    pub fn ask_done(&mut self) {
        self.ask = None;
    }

    pub fn cursor(&self) -> Option<&Place> {
        self.cursor.as_ref()
    }

    pub fn set_cursor(&mut self, place: Option<Place>) {
        self.cursor = place;
    }

    /// The first row in the list: the first root's own row. What an arrow key
    /// means when nothing has been pointed at yet.
    pub fn first_row(&self) -> Option<Place> {
        self.roots.first().map(|root| Place::root(root.clone()))
    }

    /// The row below this one, as the list reads on screen: into an open
    /// folder, else the next thing beside it, else the next thing beside
    /// whatever holds it — and off the end of a root into the root below it.
    ///
    /// Walking the list, not building it: one directory's entries and the
    /// depth of one path, never the size of the tree. `rows()` would answer
    /// the same question by flattening everything open, which is the loop the
    /// first rule is about — a keypress is not a reason to walk a project.
    pub fn next_row(&self, from: &Place, cache: &TreeCache) -> Option<Place> {
        Below::of(self, cache, from.clone()).next()
    }

    /// The row above this one: the previous thing beside it with all of its
    /// open folders walked down to the last of them, else whatever holds it.
    /// Bounded the same way — siblings and depth.
    pub fn prev_row(&self, from: &Place, cache: &TreeCache) -> Option<Place> {
        if from.path == from.root {
            // Off the top of a root into the bottom of the one above it.
            let index = self.roots.iter().position(|root| *root == from.root)?;
            let above = self.roots.get(index.checked_sub(1)?)?.clone();
            return Some(self.last_under(Place::root(above), cache));
        }
        let parent = from.path.parent()?.to_path_buf();
        match self.sibling(&parent, &from.path, -1, cache) {
            Some(before) => {
                let place = Place::new(from.root.clone(), before);
                Some(self.last_under(place, cache))
            }
            // The first row inside a folder: the row above it is the folder.
            None => Some(Place::new(from.root.clone(), parent)),
        }
    }

    /// The next row whose name begins with `prefix`, walking down from `from`
    /// and round the end of the list back to it — what typing letters at the
    /// tree means, the way it does in every file manager.
    ///
    /// `after` starts the search at the row below `from` rather than at it, so
    /// pressing the same letter again steps to the next match while typing a
    /// second letter refines the one you are on.
    ///
    /// Walked with [`FileTree::next_row`], so it costs what it finds: one
    /// directory's entries per step, stopping at the first match. Only a
    /// prefix nothing answers to pays for the whole list, and that is the one
    /// case where there is no answer to stop at.
    pub fn seek(
        &self,
        from: &Place,
        prefix: &str,
        after: bool,
        cache: &TreeCache,
    ) -> Option<Place> {
        if prefix.is_empty() {
            return None;
        }
        let matches = |place: &Place| {
            let name = match place.path == place.root {
                // A root's row says as much of its path as it takes to tell it
                // from the others, and that is the word on screen to type at.
                true => self.root_label(&place.root),
                false => place.path.file_name()?.to_string_lossy().into_owned(),
            };
            name.to_lowercase().starts_with(prefix).then_some(())
        };
        // `from` need not be a row at all — a file deleted under the cursor, a
        // row inside a folder since shut — so the lap is ended by the wrap too.
        // Once round the list: the row started from is the last one tried, so a
        // prefix only it answers to still finds it.
        let top = self.first_row()?;
        let here = (!after).then(|| from.clone());
        let on = Below::of(self, cache, from.clone());
        let round = std::iter::once(top.clone()).chain(Below::of(self, cache, top));
        let mut is_over = false;
        let lap = round.take_while(|place| !std::mem::replace(&mut is_over, place == from));
        here.into_iter().chain(on).chain(lap).find(|place| matches(place).is_some())
    }

    /// The row a folder holds this one in, or `None` at a root — what Left
    /// means on a row that is not an open folder.
    pub fn parent_row(&self, from: &Place) -> Option<Place> {
        if from.path == from.root {
            return None;
        }
        from.path
            .parent()
            .map(|parent| Place::new(from.root.clone(), parent))
    }

    /// The deepest last row this one covers: itself when it is shut or empty,
    /// else the last row inside it, and so on down. Bounded by how deep the
    /// open folders on that edge go.
    fn last_under(&self, place: Place, cache: &TreeCache) -> Place {
        let mut place = place;
        while self.is_expanded(&place.root, &place.path) {
            let Some(last) = cache
                .listings
                .get(&place.path)
                .and_then(|listing| listing.entries.last())
            else {
                break;
            };
            place = Place::new(place.root, &last.path);
        }
        place
    }

    /// The entry `step` places from `path` in its parent's listing. One pass
    /// over one directory, which is what a listing is.
    fn sibling<'a>(
        &self,
        parent: &Path,
        path: &Path,
        step: isize,
        cache: &'a TreeCache,
    ) -> Option<&'a Path> {
        let entries = &cache.listing(parent)?.entries;
        let at = entries.iter().position(|entry| entry.path == path)?;
        let next = at.checked_add_signed(step)?;
        entries.get(next).map(|entry| entry.path.as_path())
    }

    /// Apply a click to the selection. Everything a command later acts on comes
    /// out of here, so the three gestures live in one place rather than in the
    /// panel that happens to draw the rows.
    pub fn select(&mut self, place: Place, mode: SelectMode, cache: &TreeCache) {
        // Every gesture leaves the keyboard on the row it acted on, whichever
        // of the three it was — that is what makes arrowing on from a click
        // carry on from where the pointer was, and what makes a shift+arrow
        // and a shift+click the same sentence about the same list.
        self.cursor = Some(place.clone());
        match mode {
            SelectMode::Replace => {
                self.selected.clear();
                self.selected
                    .insert(place.root.clone(), vec![place.path.clone()]);
                self.anchor = Some(place);
            }
            SelectMode::Toggle => {
                let picked = self.selected.entry(place.root.clone()).or_default();
                match picked.binary_search_by(|p| p.as_path().cmp(&place.path)) {
                    Ok(index) => {
                        picked.remove(index);
                    }
                    Err(index) => picked.insert(index, place.path.clone()),
                }
                self.anchor = Some(place);
            }
            // A run is a run *on screen*, so it is measured in flattened rows
            // rather than in path order: the anchor stays put, so dragging the
            // shift-click about re-picks the run instead of growing it forever.
            //
            // And a row is a place, so a run that starts in one copy of a
            // folder and ends in the other takes in the rows between them —
            // which is what the list looks like, and the only reading of
            // "everything from here to there" that is true of the screen.
            SelectMode::Range => {
                let Some(anchor) = self.anchor.clone() else {
                    return self.select(place, SelectMode::Replace, cache);
                };
                let rows = self.rows(cache);
                let index = |wanted: &Place| {
                    let root = self.roots.iter().position(|root| *root == wanted.root)?;
                    rows.position(&wanted.path, Some(root))
                };
                let (Some(from), Some(to)) = (index(&anchor), index(&place)) else {
                    return self.select(place, SelectMode::Replace, cache);
                };
                let (first, last) = (from.min(to), from.max(to));
                let run: Vec<Place> = (first..=last)
                    .filter_map(|index| rows.get(index))
                    .filter_map(|row| {
                        Some(Place::new(self.roots.get(row.root)?.clone(), &row.entry.path))
                    })
                    .collect();
                self.set_selection(run);
            }
        }
    }

    /// What a command should act on: the selection with everything an already
    /// selected folder covers dropped, so deleting `folder/` and `folder/a.rs`
    /// together is one delete, not two — the second of which would fail.
    ///
    /// Paths, not places: two rows for one folder are one folder to delete,
    /// and a command acts on the disk. So the places are flattened to paths
    /// and sorted here rather than per root — a folder picked under one root
    /// still swallows a file picked under the other, because on disk it does.
    pub fn targets(&self) -> Vec<PathBuf> {
        let mut paths: Vec<&PathBuf> = self.selected.values().flatten().collect();
        paths.sort();
        paths.dedup();
        let mut out: Vec<PathBuf> = Vec::new();
        for path in paths {
            // Sorted component-wise, so a folder always precedes its contents
            // and the only candidate ancestor is the one kept last.
            if out.last().is_some_and(|kept| path.starts_with(kept)) {
                continue;
            }
            out.push(path.clone());
        }
        out
    }

    /// Promote a folder to a root of its own. Already-shown folders are a
    /// no-op, so asking twice does not stack two copies of it.
    ///
    /// `first` puts it at the top of the list rather than the bottom. A folder
    /// the user has just asked for is the one they want to look at, and the
    /// bottom of a sidebar already showing three projects is off the screen;
    /// a session putting its roots back wants them in the order it wrote them,
    /// which is what appending gives.
    pub fn add_root(&mut self, path: PathBuf, first: bool) -> bool {
        if self.roots.contains(&path) {
            return false;
        }
        match first {
            true => self.roots.insert(0, path),
            false => self.roots.push(path),
        }
        self.rev += 1;
        true
    }

    /// Take a folder back out of the top level. Its rows go with it — unless it
    /// also lives under a root that stays, in which case it is still on screen
    /// where it belongs and the caller has nothing to tear down.
    pub fn remove_root(&mut self, path: &Path) -> bool {
        let Some(index) = self.roots.iter().position(|root| root == path) else {
            return false;
        };
        self.roots.remove(index);
        self.rev += 1;
        self.prune();
        true
    }

    /// Forget everything filed under a folder no root shows any more.
    ///
    /// `expanded` remembers folders inside *collapsed* ones so that reopening
    /// one restores the shape it had — but a folder under no root at all is not
    /// collapsed, it is off screen with nothing that can bring it back. Left in
    /// the set it would outlive every root it could have belonged to, be
    /// written into `session.json` at exit and read back next start, so the
    /// list of open folders would only ever grow. The selection is the same
    /// question: a row that is gone is not still picked.
    ///
    /// Costs one pass over what is expanded and selected — what the user has
    /// opened and clicked, never what is on disk.
    fn prune(&mut self) {
        self.rev += 1;
        let roots = &self.roots;
        // A root that is gone takes everything filed under it with it, whether
        // or not another root happens to show the same folders: those are that
        // root's rows, and its rows are gone.
        self.expanded.retain(|root, _| roots.contains(root));
        self.selected.retain(|root, _| roots.contains(root));
        let gone = |place: &Option<Place>| {
            place
                .as_ref()
                .is_some_and(|place| !roots.contains(&place.root))
        };
        if gone(&self.anchor) {
            self.anchor = None;
        }
        // The keyboard cannot be left standing on a row that is not there; the
        // next arrow key starts at the top of the list instead.
        if gone(&self.cursor) {
            self.cursor = None;
        }
    }

    /// Rewrite every path here through `moved` — a folder was renamed, and the
    /// rows under it are the same rows at a new name (the fifth rule). Roots
    /// are keys as well as rows, so they move on both sides.
    ///
    /// Bounded by what is open and picked, never by what is on disk.
    pub fn moved(&mut self, moved: &dyn Fn(&Path) -> Option<PathBuf>) {
        // Every row here is filed under a path, so all of them may be about to
        // be spelled differently: this is a change of shape whether or not any
        // of them turns out to move.
        self.rev += 1;
        let rekey = |map: &mut HashMap<PathBuf, Vec<PathBuf>>| {
            *map = map
                .drain()
                .map(|(root, paths)| {
                    let root = moved(&root).unwrap_or(root);
                    let mut paths: Vec<PathBuf> = paths
                        .into_iter()
                        .map(|path| moved(&path).unwrap_or(path))
                        .collect();
                    paths.sort();
                    paths.dedup();
                    (root, paths)
                })
                .collect();
        };
        for root in self.roots.iter_mut() {
            if let Some(new) = moved(root) {
                *root = new;
            }
        }
        self.expanded = self
            .expanded
            .drain()
            .map(|(root, open)| {
                let root = moved(&root).unwrap_or(root);
                let open = open
                    .into_iter()
                    .map(|path| moved(&path).unwrap_or(path))
                    .collect();
                (root, open)
            })
            .collect();
        rekey(&mut self.selected);
        // The row the panel was asked about is that row wherever it has gone to.
        if let Some((ask, path)) = self.ask.take() {
            self.ask = Some((ask, moved(&path).unwrap_or(path)));
        }
        let rekey_place = |place: Option<Place>| {
            place.map(|place| Place {
                root: moved(&place.root).unwrap_or(place.root),
                path: moved(&place.path).unwrap_or(place.path),
            })
        };
        self.anchor = rekey_place(self.anchor.take());
        self.cursor = rekey_place(self.cursor.take());
    }

    /// Put a root somewhere else in the list. The order is the user's — it is
    /// which project sits above which — so it is theirs to drag around.
    pub fn move_root(&mut self, path: &Path, to: usize) -> bool {
        let Some(from) = self.roots.iter().position(|root| root == path) else {
            return false;
        };
        let to = to.min(self.roots.len().saturating_sub(1));
        if from == to {
            return false;
        }
        let root = self.roots.remove(from);
        self.roots.insert(to, root);
        self.rev += 1;
        true
    }

    /// The folders shown at the top level, in order.
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// The rows the sidebar draws, flattened when the shape they are of last
    /// moved rather than per frame. Kept fresh by [`FileTree::sync_rows`].
    pub fn visible_rows(&self) -> &Rows {
        &self.rows
    }

    /// Flatten again if anything the rows are made of has moved: this tree's
    /// shape, or what the disk has said. Two `u64` comparisons when nothing
    /// has, which is every frame but the ones where something happened.
    pub fn sync_rows(&mut self, cache: &TreeCache) {
        let from = (self.rev, cache.rev());
        if self.flattened == Some(from) {
            return;
        }
        self.rows = self.rows(cache);
        self.flattened = Some(from);
    }

    pub fn is_root(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| root == path)
    }

    /// Whether some root still shows `path`, directly or as a descendant. What
    /// says if dropping a root leaves its listings and watches worth keeping.
    pub fn covered(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }

    /// Whether `path` has a row on screen: it is a root, or every directory
    /// between it and its root is expanded. A walk *up* one path — bounded by
    /// depth, never by the size of the tree.
    pub fn is_shown(&self, root: &Path, path: &Path) -> bool {
        if path == root {
            return true;
        }
        if !path.starts_with(root) {
            return false;
        }
        let mut current = path;
        while let Some(parent) = current.parent() {
            if !self.is_expanded(root, parent) {
                return false;
            }
            if parent == root {
                return true;
            }
            current = parent;
        }
        false
    }

    /// Every directory that is on screen, which is exactly the set worth
    /// watching for changes. `expanded` remembers folders inside collapsed
    /// ones so reopening restores their shape — but they are not on screen,
    /// and an inotify watch on something nobody can see is waste.
    pub fn visible_dirs(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self.roots.clone();
        for root in &self.roots {
            let Some(open) = self.expanded.get(root) else {
                continue;
            };
            for dir in open {
                if dir != root && self.is_shown(root, dir) {
                    out.push(dir.clone());
                }
            }
        }
        // One watch per directory however many places show it: a watch is on
        // the disk, and the disk does not care which row you got there by.
        out.sort();
        out.dedup();
        out
    }

    /// The directories that must be open for `path` to be visible: its
    /// ancestors up to whichever root contains it, outermost first. Walking
    /// *up* one path, never down a tree, so revealing a file 20 levels deep
    /// costs 20 steps and 20 listings — not a traversal.
    pub fn ancestors_within_roots(&self, path: &Path) -> Vec<PathBuf> {
        let Some(root) = self
            .roots
            .iter()
            .filter(|root| path.starts_with(root))
            // The deepest matching root wins, so a nested root reveals from
            // itself rather than from the root above it.
            .max_by_key(|root| root.components().count())
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut current = path.parent();
        while let Some(dir) = current {
            out.push(dir.to_path_buf());
            if dir == root {
                break;
            }
            current = dir.parent();
        }
        out.reverse();
        out
    }

    /// What a root's row is called: its own name, and as much of the path
    /// above it as it takes to tell it from the other roots.
    ///
    /// Two checkouts of one project are the case this exists for. Both rows
    /// said `murci`, and which was which was a thing to remember rather
    /// than a thing to read — so they say `www/murci` and
    /// `Linux/murci` instead, and a third one under `Linux/old/` would
    /// say `old/murci` while the other two stayed as short as they can
    /// be. Only the ones that collide grow: a name that is already unique is
    /// never lengthened to keep a column tidy.
    ///
    /// Costed against the roots, which are the folders the user opened by
    /// hand — a handful, never a project's worth of files — and worked out on
    /// the way to a row rather than kept anywhere, so there is no second copy
    /// of a name to fall out of step when a root is added or dropped.
    fn root_label(&self, root: &Path) -> String {
        let depth = root.components().count();
        for take in 1..=depth {
            // Compared against the *same* number of components of every other
            // root: two roots are told apart by their tails, and a tail that
            // is nobody else's is as short as this one can be.
            let mine = self
                .roots
                .iter()
                .all(|other| other == root || !tail_eq(other, root, take));
            if mine {
                return tail(root, take);
            }
        }
        // Two roots that are the same path, which `add_root` does not allow —
        // or one with nothing to name it by. Either way the whole path says
        // the most that can be said.
        root.display().to_string()
    }

    /// The open subtree in display order, out of the shared cache.
    pub fn rows(&self, cache: &TreeCache) -> Rows {
        let mut out = Rows { parts: Vec::new(), len: 0, loading: cache.loading.clone() };
        // Every root carries a row of its own. It is a
        // folder like any other: it can be collapsed, selected, right-clicked
        // and acted on, which a title bar above the list could never be.
        for (index, root) in self.roots.iter().enumerate() {
            let open = self.expanded.get(root);
            let expanded = open.is_some_and(|open| open.contains(root));
            let entry = FsEntry {
                path: root.clone(),
                name: self.root_label(root),
                is_dir: true,
                // Said by its own listing: asking here is a stat on the UI thread.
                is_link: cache.listing(root).is_some_and(|listing| listing.is_link),
            };
            let own = Arc::new(DirListing { entries: vec![Arc::new(entry)], ..Default::default() });
            out.push(own, 0..1, 0, index, expanded);
            if let Some(open) = open.filter(|_| expanded) {
                out.push_folder(root, 1, index, open, cache);
            }
        }
        out
    }
}

/// The list the sidebar shows, as the runs of listings it is made of. A run
/// ends at a folder that is open, since what is in it comes next — so this
/// costs the folders on show, and a row is only made when it is drawn.
#[derive(Clone, Default)]
pub struct Rows {
    parts: Vec<Part>,
    len: usize,
    /// The folders being waited on.
    loading: HashSet<PathBuf>,
}

/// Entries of one listing that follow one another in the list.
#[derive(Clone)]
struct Part {
    /// The row the first of them is.
    start: usize,
    listing: Arc<DirListing>,
    entries: std::ops::Range<usize>,
    depth: usize,
    root: usize,
    /// Whether the last of them is an open folder. No other is.
    open: bool,
}

impl Rows {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, index: usize) -> Option<Row> {
        let part = self.parts.get(self.part_of(index))?;
        let at = part.entries.start + (index - part.start);
        let entry = part.listing.entries[..part.entries.end].get(at)?.clone();
        Some(Row {
            depth: part.depth,
            expanded: part.open && at + 1 == part.entries.end,
            loading: entry.is_dir && self.loading.contains(&entry.path),
            root: part.root,
            entry,
        })
    }

    pub fn iter(&self) -> impl Iterator<Item = Row> {
        (0..self.len).filter_map(|index| self.get(index))
    }

    /// Where a path is in the list: its first row, or the one under `root`.
    pub fn position(&self, path: &Path, root: Option<usize>) -> Option<usize> {
        self.parts
            .iter()
            .filter(|part| root.is_none_or(|root| part.root == root))
            // The entries of a listing are all of one folder.
            .filter(|part| part.depth == 0 || part.listing.entries[part.entries.start].path.parent() == path.parent())
            .find_map(|part| {
                let entries = &part.listing.entries[part.entries.clone()];
                Some(part.start + entries.iter().position(|entry| entry.path == path)?)
            })
    }

    /// The rows of the folders a row is inside, outermost first.
    pub fn above(&self, index: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let at = self.part_of(index);
        let Some(mut depth) = self.parts.get(at).map(|part| part.depth) else { return out };
        for part in self.parts[..at].iter().rev() {
            if depth == 0 {
                break;
            }
            if part.depth < depth {
                depth = part.depth;
                out.push(part.start + part.entries.len() - 1);
            }
        }
        out.reverse();
        out
    }

    /// Where each root's own row is.
    pub fn roots(&self) -> impl Iterator<Item = usize> {
        self.parts.iter().filter(|part| part.depth == 0).map(|part| part.start)
    }

    fn part_of(&self, index: usize) -> usize {
        self.parts.partition_point(|part| part.start <= index).saturating_sub(1)
    }

    fn push(&mut self, listing: Arc<DirListing>, entries: std::ops::Range<usize>, depth: usize, root: usize, open: bool) {
        if entries.is_empty() {
            return;
        }
        let start = self.len;
        self.len += entries.len();
        self.parts.push(Part { start, listing, entries, depth, root, open });
    }

    fn push_folder(&mut self, dir: &Path, depth: usize, root: usize, open: &HashSet<PathBuf>, cache: &TreeCache) {
        let Some(listing) = cache.listing(dir) else { return };
        let mut from = 0;
        // Folders come first in a listing, and only a folder can be open.
        for (at, entry) in listing.entries.iter().enumerate().take_while(|(_, entry)| entry.is_dir) {
            if open.contains(&entry.path) {
                self.push(listing.clone(), from..at + 1, depth, root, true);
                self.push_folder(&entry.path, depth + 1, root, open, cache);
                from = at + 1;
            }
        }
        self.push(listing.clone(), from..listing.entries.len(), depth, root, false);
    }
}

/// The last `take` named components of a path, as a row would show them:
/// `murci`, then `www/murci`, then `Data/www/murci`.
///
/// Only the named ones, so the leading `/` — and a Windows `C:\` — is never
/// one of them: they say nothing about which folder this is, and a label that
/// grew to `/` would be a label that grew for nothing.
pub fn tail(path: &Path, take: usize) -> String {
    let named: Vec<String> = path
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let from = named.len().saturating_sub(take.max(1));
    match named[from..].join("/") {
        // A path with no name in it at all — `/`, or a drive on its own.
        joined if joined.is_empty() => path.display().to_string(),
        joined => joined,
    }
}

/// Whether two paths end in the same `take` named components — the question
/// "does this label belong to anyone else", asked without building either
/// label. It is asked once per other candidate per level, so the answer is
/// worth having for the price of no allocation at all.
pub fn tail_eq(a: &Path, b: &Path, take: usize) -> bool {
    fn names(path: &Path, take: usize) -> impl Iterator<Item = &std::ffi::OsStr> {
        path.components()
            .rev()
            .filter_map(|part| match part {
                std::path::Component::Normal(name) => Some(name),
                _ => None,
            })
            .take(take.max(1))
    }
    names(a, take).eq(names(b, take))
}


#[cfg(test)]
mod tests {
    use super::*;

    /// A tree showing one folder, expanded — what these tests almost always
    /// want to start from. There is no "reset to this folder" any more: a
    /// folder arriving is a folder added, so the setup says exactly that.
    fn rooted(root: &Path) -> FileTree {
        let mut tree = FileTree::default();
        tree.add_root(root.to_path_buf(), true);
        tree.expand(&Place::root(root.to_path_buf()));
        tree
    }

    /// What is on screen is kept; what has only been browsed is not.
    ///
    /// The listing of a collapsed folder is worth keeping — reopening it draws
    /// the rows at once — right up until it is the whole history of a session
    /// spent looking around a big project. Then the ones nobody is showing go,
    /// and the ones somebody is showing stay however far over the budget the
    /// tree on screen happens to be.
    #[test]
    fn listings_nobody_is_showing_are_let_go_once_there_are_enough_of_them() {
        let mut cache = TreeCache::default();
        let listing = |dir: &Path, count: usize| DirListing {
            entries: (0..count)
                .map(|n| {
                    let name = format!("file-{n}.rs");
                    std::sync::Arc::new(FsEntry { path: dir.join(&name), name, is_dir: false, is_link: false })
                })
                .collect(),
            ..Default::default()
        };

        // Two folders on screen, and a browse through a great many that are
        // not: well past the budget between them.
        let shown: Vec<PathBuf> =
            vec![PathBuf::from("/project"), PathBuf::from("/project/src")];
        for dir in &shown {
            cache.listed(dir.clone(), listing(dir, 50));
        }
        for n in 0..1_000 {
            let dir = PathBuf::from(format!("/project/node_modules/pkg-{n}"));
            cache.listed(dir.clone(), listing(&dir, 30));
        }
        assert_eq!(cache.listings.len(), 1_002);
        let rev = cache.rev();

        cache.prune(&shown);
        assert_eq!(
            cache.listings.keys().cloned().collect::<std::collections::BTreeSet<_>>(),
            shown.iter().cloned().collect::<std::collections::BTreeSet<_>>(),
        );
        assert!(cache.rev() > rev, "a listing let go is something derived from");

        // Under the budget, a collapsed folder keeps its rows: the whole point
        // of holding one at all.
        let mut cache = TreeCache::default();
        let browsed = PathBuf::from("/project/src/ui");
        cache.listed(PathBuf::from("/project"), listing(Path::new("/project"), 50));
        cache.listed(browsed.clone(), listing(&browsed, 50));
        cache.prune(&[PathBuf::from("/project")]);
        assert!(
            cache.has_listing(&browsed),
            "a hundred entries is not a reason to make the user wait again"
        );

        // And a listing already on its way is not thrown away for arriving
        // late: it was asked for, and something is waiting for it.
        let mut cache = TreeCache::default();
        for n in 0..1_000 {
            let dir = PathBuf::from(format!("/project/pkg-{n}"));
            cache.listed(dir.clone(), listing(&dir, 30));
        }
        let coming = PathBuf::from("/project/pkg-1");
        assert!(cache.claim(&coming));
        cache.prune(&[]);
        assert!(cache.has_listing(&coming), "it is in flight and was kept");
        assert_eq!(cache.listings.len(), 1);
    }

    /// A directory has one listing out at a time, and a directory that moves
    /// while its listing is out is asked once more — once, however many events
    /// there were. Two snapshots of one directory in the air is how the older
    /// of them ends up being the one that is kept.
    #[test]
    fn one_listing_at_a_time_and_one_more_if_it_moved() {
        let mut cache = TreeCache::default();
        let dir = PathBuf::from("/tmp/project");

        assert!(cache.claim(&dir), "nothing out: this one goes");
        assert!(!cache.claim(&dir), "one is already out");
        assert!(!cache.claim(&dir), "and still only one");

        // Everything that arrived while it was out comes to a single redispatch.
        cache.listed(dir.clone(), DirListing::default());
        assert!(cache.went_stale(&dir), "it moved while the listing was out");
        assert!(!cache.went_stale(&dir), "and is asked about exactly once");

        assert!(cache.claim(&dir), "the door is free again");
        cache.listed(dir.clone(), DirListing::default());
        assert!(!cache.went_stale(&dir), "nothing happened this time");
    }

    /// The rows are flattened when the shape they are of moves, and read the
    /// rest of the time — and *what is picked* is not part of that shape.
    /// Arrowing down the tree moves the selection on every key repeat; if that
    /// counted, the list would be rebuilt as fast as the key repeats for a
    /// list that has not changed at all.
    #[test]
    fn the_rows_are_flattened_when_the_shape_moves_and_not_when_it_does_not() {
        let mut cache = TreeCache::default();
        let root = PathBuf::from("/p");
        let (dir, rows) = listing("/p", &[("src", true), ("README.md", false)]);
        cache.listed(dir, rows);
        let (sub, sub_listing) = listing("/p/src", &[("main.rs", false)]);

        let mut tree = FileTree::default();
        tree.add_root(root.clone(), false);
        tree.expand(&Place::root(root.clone()));
        tree.sync_rows(&cache);
        let flattened = tree.flattened;
        assert_eq!(tree.visible_rows().len(), 3, "the root and what is under it");

        // Nothing moved: the same list, and no work to produce it.
        tree.sync_rows(&cache);
        assert_eq!(tree.flattened, flattened, "nothing moved, nothing flattened");

        // Picking a row is not a change of shape.
        tree.select(
            Place::new(root.clone(), Path::new("/p/README.md")),
            SelectMode::Replace,
            &cache,
        );
        tree.sync_rows(&cache);
        assert_eq!(tree.flattened, flattened, "what is picked is not what is shown");

        // Opening one is.
        tree.expand(&Place::new(root.clone(), &sub));
        tree.sync_rows(&cache);
        assert_ne!(tree.flattened, flattened, "a folder was opened");
        let flattened = tree.flattened;
        assert_eq!(tree.visible_rows().len(), 3, "and there is nothing in it yet");

        // And so is the disk answering.
        cache.listed(sub.clone(), sub_listing.clone());
        tree.sync_rows(&cache);
        assert_ne!(tree.flattened, flattened, "the disk said what is in it");
        assert_eq!(tree.visible_rows().len(), 4);
        let built = tree.rows(&cache);
        let names = |rows: &Rows| rows.iter().map(|r| r.entry.path.clone()).collect::<Vec<_>>();
        assert_eq!(names(tree.visible_rows()), names(&built), "and it says the same thing");

        // A watcher fires for every file a build writes, and the listing that
        // comes back is usually the folder exactly as it already was. Saying
        // the same thing twice is not a change of shape.
        let flattened = tree.flattened;
        cache.listed(sub, sub_listing);
        tree.sync_rows(&cache);
        assert_eq!(tree.flattened, flattened, "the same listing is not news");
    }

    /// The spinner is about the user waiting, not about a listing being out:
    /// a relist behind rows already on screen must not put one on the row.
    #[test]
    fn a_relist_behind_rows_shows_no_spinner() {
        let mut cache = TreeCache::default();
        let dir = PathBuf::from("/tmp/project");
        cache.listed(dir.clone(), DirListing::default());

        assert!(cache.claim(&dir));
        assert!(!cache.loading.contains(&dir), "the rows are there; nobody is waiting");

        cache.waiting(&dir);
        assert!(cache.loading.contains(&dir));
        cache.listed(dir.clone(), DirListing::default());
        assert!(!cache.loading.contains(&dir), "and it comes off when the disk answers");
    }

    fn listing(dir: &str, names: &[(&str, bool)]) -> (PathBuf, DirListing) {
        let dir = PathBuf::from(dir);
        let entries = names
            .iter()
            .map(|(name, is_dir)| FsEntry {
                path: dir.join(name),
                name: (*name).to_string(),
                is_dir: *is_dir,
                is_link: false,
            })
            .map(std::sync::Arc::new)
            .collect();
        (
            dir,
            DirListing {
                entries,
                ..Default::default()
            },
        )
    }

    /// The user folder shows up beside the folders on show, with a header row of its
    /// own, and without disturbing the project's rows.
    #[test]
    fn extra_root_gets_its_own_row() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing("/project", &[("src", true), ("main.rs", false)]);
        tree.add_root(root.clone(), true);

        tree.expand(&Place::root(root.clone()));
        cache.listed(root, root_listing);

        let (user, user_listing) = listing("/user", &[("keymap.json", false)]);
        assert!(tree.add_root(user.clone(), false));
        // Adding the same folder twice must not stack two copies of it.
        assert!(!tree.add_root(user.clone(), false));
        cache.listed(user.clone(), user_listing);

        let names: Vec<String> =
            tree.rows(&cache).iter().map(|r| r.entry.name.clone()).collect();
        // A root is a row too, with its contents indented under it.
        assert_eq!(names, ["project", "src", "main.rs", "user"]);
        assert_eq!(tree.rows(&cache).get(1).unwrap().depth, 1);

        tree.expand(&Place::root(user));
        let rows = tree.rows(&cache);
        assert_eq!(rows.iter().last().unwrap().entry.name, "keymap.json");
        assert_eq!(rows.iter().last().unwrap().depth, 1);
    }

    /// Any shape of tree reads as every open folder written out in full does.
    #[test]
    fn the_rows_are_the_open_folders_written_out() {
        fn flat(tree: &FileTree, cache: &TreeCache, dir: &Path, root: usize, depth: usize, out: &mut Vec<(PathBuf, usize, usize, bool)>) {
            let Some(listing) = cache.listing(dir) else { return };
            for entry in &listing.entries {
                let open = entry.is_dir && tree.is_expanded(&tree.roots()[root], &entry.path);
                out.push((entry.path.clone(), depth, root, open));
                if open {
                    flat(tree, cache, &entry.path, root, depth + 1, out);
                }
            }
        }
        let mut roll = crate::testing::dice(13);
        for _ in 0..200 {
            let (mut tree, mut cache) = (FileTree::default(), TreeCache::default());
            let mut dirs = vec![PathBuf::from("/a"), PathBuf::from("/b")];
            dirs.truncate(1 + roll(2));
            let mut at = 0;
            while at < dirs.len() && at < 12 {
                let dir = dirs[at].clone();
                at += 1;
                let entries: Vec<(String, bool)> =
                    (0..roll(4)).map(|n| (format!("d{n}"), true)).chain((0..roll(4)).map(|n| (format!("f{n}"), false))).collect();
                dirs.extend(entries.iter().filter(|e| e.1).map(|e| dir.join(&e.0)));
                if roll(5) > 0 {
                    let entries: Vec<(&str, bool)> = entries.iter().map(|e| (e.0.as_str(), e.1)).collect();
                    cache.listed(dir.clone(), listing(dir.to_str().unwrap(), &entries).1);
                }
            }
            for root in dirs.iter().filter(|dir| dir.components().count() == 2) {
                tree.add_root(root.clone(), false);
            }
            // A folder of the first root shown as a root of its own as well.
            if let Some(inner) = dirs.iter().find(|dir| dir.components().count() == 3) {
                tree.add_root(inner.clone(), false);
            }
            for root in tree.roots().to_vec() {
                for dir in dirs.iter().filter(|dir| dir.starts_with(&root)) {
                    if roll(3) > 0 {
                        tree.expand(&Place::new(root.clone(), dir.clone()));
                    }
                }
            }
            let mut wanted = Vec::new();
            for (index, root) in tree.roots().iter().enumerate() {
                let open = tree.is_expanded(root, root);
                wanted.push((root.clone(), 0, index, open));
                if open {
                    flat(&tree, &cache, root, index, 1, &mut wanted);
                }
            }
            let rows = tree.rows(&cache);
            let got: Vec<_> = rows.iter().map(|r| (r.entry.path.clone(), r.depth, r.root, r.expanded)).collect();
            assert_eq!(got, wanted);
            assert_eq!(rows.len(), wanted.len());
            assert!(rows.get(rows.len()).is_none());
            for (at, (path, depth, root, _)) in wanted.iter().enumerate() {
                assert_eq!(rows.position(path, Some(*root)), Some(at));
                assert_eq!(rows.position(path, None), wanted.iter().position(|row| row.0 == *path));
                let mut above = Vec::new();
                let mut want = *depth;
                for up in (0..at).rev() {
                    if wanted[up].1 < want {
                        want = wanted[up].1;
                        above.insert(0, up);
                    }
                }
                assert_eq!(rows.above(at), above);
            }
        }
    }

    /// Collapsing the root hides its contents without touching the extra roots.
    #[test]
    fn the_root_row_collapses() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing("/project", &[("src", true)]);
        tree.add_root(root.clone(), true);

        tree.expand(&Place::root(root.clone()));
        cache.listed(root.clone(), root_listing);
        tree.collapse(&Place::root(root.clone()));

        let names: Vec<String> =
            tree.rows(&cache).iter().map(|r| r.entry.name.clone()).collect();
        assert_eq!(names, ["project"]);
    }

    /// A folder swallows everything selected under it: one delete, not two.
    #[test]
    fn targets_drop_what_a_selected_folder_covers() {
        let mut tree = rooted(&PathBuf::from("/p"));
        tree.set_selection(
            [
                "/p/folder",
                "/p/folder/deep/x.rs",
                "/p/folder/file.js",
                "/p/folderly/a.rs",
                "/p/other.rs",
            ]
            .into_iter()
            .map(|path| Place::new("/p", path))
            .collect(),
        );
        assert_eq!(
            tree.targets(),
            [
                PathBuf::from("/p/folder"),
                // A name that merely starts with the same letters is not under it.
                PathBuf::from("/p/folderly/a.rs"),
                PathBuf::from("/p/other.rs"),
            ]
        );
    }

    /// The keyboard walks the same list the screen shows — down into open
    /// folders, along, out of them, and across from one root to the next —
    /// without ever flattening it. So the arrows and the rows can never
    /// disagree, and a keypress costs a directory and a depth rather than a
    /// walk of everything the user has opened.
    #[test]
    fn the_keyboard_walks_the_list_the_screen_shows() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        for (dir, entries) in [
            ("/p", vec![("src", true), ("z.rs", false)]),
            ("/p/src", vec![("deep", true), ("main.rs", false)]),
            ("/p/src/deep", vec![("in.rs", false)]),
            ("/other", vec![("only.rs", false)]),
        ] {
            let (dir, listing) = listing(dir, &entries);
            cache.listed(dir, listing);
        }
        tree.add_root(PathBuf::from("/p"), true);

        tree.expand(&Place::root(PathBuf::from("/p").clone()));
        tree.add_root(PathBuf::from("/other"), false);
        for dir in ["/p/src", "/p/src/deep"] {
            tree.expand(&Place::new("/p", dir));
        }
        tree.expand(&Place::root(PathBuf::from("/other")));

        let rows: Vec<Place> = tree
            .rows(&cache)
            .iter()
            .map(|row| Place::new(tree.roots[row.root].clone(), &row.entry.path))
            .collect();
        // The list as drawn: two roots, one of them opened three levels down.
        assert_eq!(
            rows.iter().map(|place| place.path.clone()).collect::<Vec<_>>(),
            [
                PathBuf::from("/p"),
                PathBuf::from("/p/src"),
                PathBuf::from("/p/src/deep"),
                PathBuf::from("/p/src/deep/in.rs"),
                PathBuf::from("/p/src/main.rs"),
                PathBuf::from("/p/z.rs"),
                PathBuf::from("/other"),
                PathBuf::from("/other/only.rs"),
            ]
        );
        for (index, place) in rows.iter().enumerate() {
            assert_eq!(
                tree.next_row(place, &cache).as_ref(),
                rows.get(index + 1),
                "down from {}",
                place.path.display()
            );
            assert_eq!(
                tree.prev_row(place, &cache).as_ref(),
                index.checked_sub(1).and_then(|i| rows.get(i)),
                "up from {}",
                place.path.display()
            );
        }
    }

    /// Typing letters at the tree goes to the next row that starts with them,
    /// round the end of the list and back — and the same letter again is "the
    /// next one of those" rather than a longer word.
    #[test]
    fn typing_at_the_tree_walks_to_the_next_row_that_starts_with_it() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing(
            "/p",
            &[
                ("src", true),
                ("Cargo.toml", false),
                ("readme.md", false),
                ("run.sh", false),
            ],
        );
        tree.add_root(root.clone(), true);

        tree.expand(&Place::root(root.clone()));
        cache.listed(root, root_listing);

        let at = |path: &str| Place::new("/p", path);
        fn seek(
            tree: &FileTree,
            cache: &TreeCache,
            from: &Place,
            prefix: &str,
            after: bool,
        ) -> Option<PathBuf> {
            tree.seek(from, prefix, after, cache).map(|place| place.path)
        }
        macro_rules! seek {
            ($from:expr, $prefix:expr, $after:expr) => {
                seek(&tree, &cache, &$from, $prefix, $after)
            };
        }

        // From the root's own row, `r` finds the first row below it that
        // starts with one — the search begins *after* where you are, so the
        // same letter again steps on.
        let first = seek!(at("/p"), "r", true).unwrap();
        assert_eq!(first, PathBuf::from("/p/readme.md"));
        assert_eq!(
            seek!(at("/p/readme.md"), "r", true),
            Some(PathBuf::from("/p/run.sh"))
        );
        // And round the end of the list back to the first one.
        assert_eq!(
            seek!(at("/p/run.sh"), "r", true),
            Some(PathBuf::from("/p/readme.md"))
        );

        // A second letter refines the row you are on rather than stepping off
        // it: `re` typed at `readme.md` is still `readme.md`.
        assert_eq!(
            seek!(at("/p/readme.md"), "re", false),
            Some(PathBuf::from("/p/readme.md"))
        );

        // Case is not something anybody types deliberately.
        assert_eq!(
            seek!(at("/p"), "c", true),
            Some(PathBuf::from("/p/Cargo.toml"))
        );

        // Every row there is, once each, from any of them.
        let rows = |from: &str| Below::of(&tree, &cache, at(from)).map(|place| place.path).collect::<Vec<_>>();
        let all = rows("/p");
        for (index, path) in all.iter().enumerate() {
            assert_eq!(rows(path.to_str().unwrap()), all[index + 1..]);
        }

        // A prefix nothing answers to finds nothing, having tried every row
        // exactly once.
        assert_eq!(seek!(at("/p"), "zz", true), None);

        // A folder that is shut has nothing under it to find: the rows are the
        // rows on screen, which is what typing is aimed at.
        assert_eq!(seek!(at("/p"), "s", true), Some(PathBuf::from("/p/src")));
        cache.listed(
            PathBuf::from("/p/src"),
            listing("/p/src", &[("stray.rs", false)]).1,
        );
        assert_eq!(seek!(at("/p/src"), "s", true), Some(PathBuf::from("/p/src")));
        tree.expand(&at("/p/src"));
        assert_eq!(
            seek!(at("/p/src"), "s", true),
            Some(PathBuf::from("/p/src/stray.rs"))
        );

        // A cursor on a row that is not in the list — deleted, or under a shut
        // folder — must not send a prefix nothing answers to round forever.
        assert_eq!(seek!(at("/p/gone.rs"), "zz", true), None);
        assert_eq!(seek!(at("/p/gone.rs"), "zz", false), None);
        tree.collapse(&at("/p/src"));
        assert_eq!(seek!(at("/p/src/stray.rs"), "zz", true), None);
        assert_eq!(
            seek!(at("/p/gone.rs"), "ru", false),
            Some(PathBuf::from("/p/run.sh"))
        );
    }

    /// The three click gestures, against the rows actually on screen.
    #[test]
    fn clicks_replace_toggle_and_range() {
        let mut tree = FileTree::default();
        let (root, root_listing) = listing("/p", &[("a.rs", false), ("b.rs", false), ("c.rs", false)]);
        let mut cache = TreeCache::default();
        tree.add_root(root.clone(), true);

        tree.expand(&Place::root(root.clone()));
        cache.listed(root, root_listing);

        let at = |path: &str| Place::new("/p", path);
        let picked = |tree: &FileTree| -> Vec<PathBuf> {
            tree.selection().into_iter().map(|place| place.path).collect()
        };

        tree.select(at("/p/a.rs"), SelectMode::Replace, &cache);
        assert_eq!(picked(&tree), [PathBuf::from("/p/a.rs")]);

        tree.select(at("/p/c.rs"), SelectMode::Toggle, &cache);
        assert_eq!(
            picked(&tree),
            [PathBuf::from("/p/a.rs"), PathBuf::from("/p/c.rs")]
        );
        // Ctrl-clicking the same row again takes it back out.
        tree.select(at("/p/c.rs"), SelectMode::Toggle, &cache);
        assert_eq!(picked(&tree), [PathBuf::from("/p/a.rs")]);
        assert!(!tree.is_selected(Path::new("/p"), Path::new("/p/c.rs")));

        // The anchor is the last click — the run reaches back to it, and the
        // root row above `a.rs` is not in it.
        tree.select(at("/p/a.rs"), SelectMode::Replace, &cache);
        tree.select(at("/p/c.rs"), SelectMode::Range, &cache);
        assert_eq!(
            picked(&tree),
            [
                PathBuf::from("/p/a.rs"),
                PathBuf::from("/p/b.rs"),
                PathBuf::from("/p/c.rs")
            ]
        );
        // Re-picking the run shrinks it rather than growing it.
        tree.select(at("/p/b.rs"), SelectMode::Range, &cache);
        assert_eq!(
            picked(&tree),
            [PathBuf::from("/p/a.rs"), PathBuf::from("/p/b.rs")]
        );
    }

    /// Revealing walks up one path, and stops at the root that contains it.
    #[test]
    fn ancestors_stop_at_the_containing_root() {
        let mut tree = rooted(&PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/home/user/.config/murci"), false);

        assert_eq!(
            tree.ancestors_within_roots(Path::new("/project/src/ui/menu.rs")),
            [
                PathBuf::from("/project"),
                PathBuf::from("/project/src"),
                PathBuf::from("/project/src/ui"),
            ]
        );
        // The user folder is its own root, not something under another.
        assert_eq!(
            tree.ancestors_within_roots(Path::new("/home/user/.config/murci/keymap.json")),
            [PathBuf::from("/home/user/.config/murci")]
        );
        // A path outside every root reveals nothing rather than walking up to /.
        assert!(tree
            .ancestors_within_roots(Path::new("/elsewhere/file.rs"))
            .is_empty());
    }

    /// Promoting adds a top-level row; unpromoting takes it away again, and
    /// says whether anything else still shows the folder.
    #[test]
    fn a_root_can_be_dragged_to_another_place() {
        let mut tree = FileTree::default();
        for path in ["/a", "/b", "/c"] {
            tree.add_root(PathBuf::from(path), false);
        }
        assert!(tree.move_root(Path::new("/c"), 0));
        assert_eq!(
            tree.roots,
            vec![PathBuf::from("/c"), PathBuf::from("/a"), PathBuf::from("/b")]
        );
        // Where it already is is nothing to do, and past the end is the end.
        assert!(!tree.move_root(Path::new("/c"), 0));
        assert!(tree.move_root(Path::new("/c"), 9));
        assert_eq!(tree.roots.last(), Some(&PathBuf::from("/c")));
        // A path that is not a root has no place in the list to move.
        assert!(!tree.move_root(Path::new("/nope"), 0));
    }

    #[test]
    fn roots_come_and_go() {
        let mut tree = rooted(&PathBuf::from("/project"));
        assert!(tree.add_root(PathBuf::from("/project/src"), false));
        assert!(tree.is_root(Path::new("/project/src")));
        assert_eq!(
            tree.roots,
            [PathBuf::from("/project"), PathBuf::from("/project/src")]
        );

        // A folder promoted out of a root it already lives in is still on
        // screen under that root once its own row goes.
        assert!(tree.remove_root(Path::new("/project/src")));
        assert!(!tree.remove_root(Path::new("/project/src")));
        assert!(tree.covered(Path::new("/project/src")));

        // The last root leaving takes everything with it.
        assert!(tree.remove_root(Path::new("/project")));
        assert!(!tree.covered(Path::new("/project/src")));
        assert!(tree.rows(&TreeCache::default()).is_empty());
    }

    /// A folder promoted out of a root that stays on screen is in the list
    /// twice — once where it has always been, once as a root of its own — and
    /// so is everything under it. They are the same folder and one path, so
    /// what tells the two rows apart is the root each was reached through.
    /// Without that, whatever the panel files per row (where the row is
    /// sliding to) is one thing shared by two places in the list.
    #[test]
    fn a_root_inside_a_root_is_two_places_not_one_row() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing("/murci", &[("user", true)]);
        tree.add_root(root.clone(), true);

        tree.expand(&Place::root(root.clone()));
        cache.listed(root.clone(), root_listing);
        let (user, user_listing) = listing("/murci/user", &[("readme.md", false)]);
        assert!(tree.add_root(user.clone(), false));
        cache.listed(user.clone(), user_listing);
        tree.expand(&Place::root(user.clone()));
        // Open under the project as well, so both copies show their contents.
        tree.expand(&Place::new(root.clone(), user.clone()));

        let rows = tree.rows(&cache);
        let rows: Vec<Row> = rows.iter().collect();
        let places: Vec<(usize, &Path, usize)> = rows
            .iter()
            .map(|row| (row.root, row.entry.path.as_path(), row.depth))
            .collect();
        assert_eq!(
            places,
            [
                (0, root.as_path(), 0),
                (0, user.as_path(), 1),
                (0, Path::new("/murci/user/readme.md"), 2),
                (1, user.as_path(), 0),
                (1, Path::new("/murci/user/readme.md"), 1),
            ]
        );
        // Two rows for one path, and no two rows that are the same place.
        let mut keys: Vec<(usize, &Path)> = places.iter().map(|(r, p, _)| (*r, *p)).collect();
        keys.sort();
        let before = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), before, "two rows cannot be one place");
    }

    /// The two copies are two rows all the way down: opening one is not
    /// opening the other, and clicking one is not clicking the other.
    #[test]
    fn the_two_copies_of_a_folder_are_opened_and_picked_apart() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing("/murci", &[("user", true)]);
        tree.add_root(root.clone(), true);

        tree.expand(&Place::root(root.clone()));
        cache.listed(root.clone(), root_listing);
        let (user, user_listing) = listing("/murci/user", &[("readme.md", false)]);
        tree.add_root(user.clone(), false);
        cache.listed(user.clone(), user_listing);

        // Open the copy that is a root of its own. The one under the project
        // stays shut, so `readme.md` has exactly one row.
        tree.expand(&Place::root(user.clone()));
        let rows = tree.rows(&cache);
        let readme: Vec<usize> = rows
            .iter()
            .filter(|row| row.entry.name == "readme.md")
            .map(|row| row.root)
            .collect();
        assert_eq!(readme, [1], "only the root's own copy is open");
        assert!(!tree.is_expanded(&root, &user));

        // Open the other one too and there are two of it, one per place.
        tree.expand(&Place::new(root.clone(), user.clone()));
        let rows = tree.rows(&cache);
        let readme: Vec<usize> = rows
            .iter()
            .filter(|row| row.entry.name == "readme.md")
            .map(|row| row.root)
            .collect();
        assert_eq!(readme, [0, 1]);

        // And picking one row picks that row. The file is one file — a
        // command still acts on it once — but only the row clicked is drawn
        // as chosen.
        let readme_path = user.join("readme.md");
        tree.select(
            Place::new(user.clone(), readme_path.clone()),
            SelectMode::Replace,
            &cache,
        );
        assert!(tree.is_selected(&user, &readme_path));
        assert!(!tree.is_selected(&root, &readme_path));
        assert_eq!(tree.targets(), std::slice::from_ref(&readme_path));

        // Selected in both places is still one thing to act on.
        tree.select(
            Place::new(root.clone(), readme_path.clone()),
            SelectMode::Toggle,
            &cache,
        );
        assert!(tree.is_selected(&root, &readme_path));
        assert_eq!(tree.targets(), [readme_path]);

        // A root leaving takes its own rows and leaves the other's alone.
        tree.remove_root(&user);
        assert!(tree.is_expanded(&root, &user));
        assert!(!tree.is_expanded(&user, &user));
    }

    /// Loading a folder drops what the roots that are leaving held, and only
    /// that: a row under the folder being loaded is a row that is still on
    /// screen, and clicking Open Folder on the project you are already in must
    /// Closing a folder takes what it was showing with it, and leaves what the
    /// other folders show exactly where it was. This is what `Open Folder`
    /// comes to now that nothing resets the tree: it closes each root the way
    /// closing one always worked, and the last one left is the one asked for.
    #[test]
    fn closing_a_folder_keeps_what_the_others_still_show() {
        let cache = TreeCache::default();
        let mut tree = rooted(&PathBuf::from("/p"));
        tree.add_root(PathBuf::from("/other"), false);
        tree.select(Place::new("/p", "/p/a.rs"), SelectMode::Replace, &cache);
        tree.select(
            Place::new("/other", "/other/b.rs"),
            SelectMode::Toggle,
            &cache,
        );

        assert!(tree.remove_root(Path::new("/other")));
        assert!(tree.is_selected(Path::new("/p"), Path::new("/p/a.rs")));
        assert!(!tree.is_selected(Path::new("/other"), Path::new("/other/b.rs")));
        assert_eq!(tree.selection(), [Place::new("/p", "/p/a.rs")]);

        // And with that one closed too there is nothing left picked — the
        // folder arriving after it has had no gestures made in it.
        assert!(tree.remove_root(Path::new("/p")));
        tree.add_root(PathBuf::from("/elsewhere"), true);
        assert!(tree.selection().is_empty());
        assert!(tree.anchor().is_none());
    }

    /// Two checkouts of one project are two rows saying the same word. Each
    /// row says as much of the path above it as it takes to be told from the
    /// others, and no more.
    #[test]
    fn roots_that_share_a_name_say_where_they_are() {
        let name_of = |tree: &FileTree, path: &str| {
            tree.rows(&TreeCache::default())
                .iter()
                .find(|row| row.entry.path == *path)
                .map(|row| row.entry.name.clone())
                .expect("no row for that root")
        };

        let mut tree = rooted(&PathBuf::from("/disk/www/murci"));
        assert_eq!(name_of(&tree, "/disk/www/murci"), "murci");

        // The second one arrives, and both rows grow by exactly one folder.
        tree.add_root(PathBuf::from("/disk/Software/Linux/murci"), false);
        assert_eq!(name_of(&tree, "/disk/www/murci"), "www/murci");
        assert_eq!(
            name_of(&tree, "/disk/Software/Linux/murci"),
            "Linux/murci"
        );

        // A root that is nobody else's name is left alone by both of them.
        tree.add_root(PathBuf::from("/home/somebody/notes"), false);
        assert_eq!(name_of(&tree, "/home/somebody/notes"), "notes");

        // A third with the same *parent* name too keeps going until it is its
        // own — and takes only the one that shares it along.
        tree.add_root(PathBuf::from("/backup/www/murci"), false);
        assert_eq!(
            name_of(&tree, "/disk/www/murci"),
            "disk/www/murci"
        );
        assert_eq!(
            name_of(&tree, "/backup/www/murci"),
            "backup/www/murci"
        );
        assert_eq!(
            name_of(&tree, "/disk/Software/Linux/murci"),
            "Linux/murci"
        );

        // And when the clash goes, the name goes back to being short.
        tree.remove_root(Path::new("/backup/www/murci"));
        tree.remove_root(Path::new("/disk/Software/Linux/murci"));
        assert_eq!(name_of(&tree, "/disk/www/murci"), "murci");
    }

    /// A folder the user has just asked for lands at the top, where the tree
    /// scrolls to; a session's roots come back in the order it wrote them.
    #[test]
    fn an_asked_for_root_lands_first() {
        let mut tree = rooted(&PathBuf::from("/project"));
        assert!(tree.add_root(PathBuf::from("/restored"), false));
        assert!(tree.add_root(PathBuf::from("/asked"), true));
        assert_eq!(
            tree.roots,
            [
                PathBuf::from("/asked"),
                PathBuf::from("/project"),
                PathBuf::from("/restored")
            ]
        );
    }

    /// A root leaving takes what was open and picked under it. What stays is
    /// what another root still shows — a folder promoted out of a project keeps
    /// its shape when its own row goes, because the project is still there.
    #[test]
    fn a_root_leaving_takes_its_open_folders() {
        let mut tree = rooted(&PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/elsewhere"), false);
        {
            let dir = "/project/src";
            tree.expand(&Place::new("/project", dir));
        }
        for dir in ["/elsewhere/lib", "/elsewhere/lib/deep"] {
            tree.expand(&Place::new("/elsewhere", dir));
        }
        tree.set_selection(vec![
            Place::new("/elsewhere", "/elsewhere/lib/deep/file.rs"),
            Place::new("/project", "/project/src/main.rs"),
        ]);
        tree.set_anchor(Some(Place::new("/elsewhere", "/elsewhere/lib/deep/file.rs")));

        assert!(tree.remove_root(Path::new("/elsewhere")));
        assert_eq!(
            tree.open_folders(),
            [
                Place::root("/project"),
                Place::new("/project", "/project/src"),
            ]
        );
        assert_eq!(
            tree.selection(),
            [Place::new("/project", "/project/src/main.rs")]
        );
        assert_eq!(tree.anchor(), None);

        // Promoted out of a root that stays: the project's own rows are the
        // project's, and the row that left took only what it was told about
        // itself.
        tree.add_root(PathBuf::from("/project/src"), false);
        assert!(tree.remove_root(Path::new("/project/src")));
        assert!(tree.is_expanded(Path::new("/project"), Path::new("/project/src")));
        assert_eq!(
            tree.selection(),
            [Place::new("/project", "/project/src/main.rs")]
        );
    }

    /// Only what is on screen is watched — never a whole tree.
    #[test]
    fn visible_dirs_are_roots_plus_expanded() {
        let mut tree = rooted(&PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/user"), false);
        tree.expand(&Place::new("/project", "/project/src"));

        assert_eq!(
            tree.visible_dirs(),
            [
                PathBuf::from("/project"),
                PathBuf::from("/project/src"),
                PathBuf::from("/user")
            ]
        );

        // A folder remembered as expanded inside a collapsed one is not on
        // screen, so it is not watched either.
        tree.expand(&Place::new("/project", "/project/src/ui"));
        tree.collapse(&Place::new("/project", "/project/src"));
        assert!(!tree.is_shown(Path::new("/project"), Path::new("/project/src/ui")));
        assert_eq!(
            tree.visible_dirs(),
            [PathBuf::from("/project"), PathBuf::from("/user")]
        );

        // Collapsing the root takes everything under it off screen; the root's
        // own row stays, and so does its watch.
        tree.expand(&Place::new("/project", "/project/src"));
        tree.collapse(&Place::root("/project"));
        assert!(!tree.is_shown(Path::new("/project"), Path::new("/project/src")));
        assert_eq!(
            tree.visible_dirs(),
            [PathBuf::from("/project"), PathBuf::from("/user")]
        );
    }
}
