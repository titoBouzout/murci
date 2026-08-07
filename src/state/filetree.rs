//! File tree state. Directories are listed lazily, one level per expand, on the
//! fs worker — the UI thread never touches the filesystem.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FsEntry {
    pub path: PathBuf,
    pub name: String,
    /// What it *behaves* like: a link to a directory is a directory, and opens
    /// like one. `is_link` says how you got there, not what you got.
    pub is_dir: bool,
    pub is_link: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DirListing {
    pub entries: Vec<FsEntry>,
    pub error: Option<String>,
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

/// What the disk said, shared by every window.
///
/// One listing per directory and one watch per directory, however many windows
/// happen to be showing it: the listings are a cache of the same disk, and a
/// second copy would be a second watch on every folder for no gain. What each
/// window owns is the *shape* it is showing — which roots, which of them are
/// open, what is selected — and that is `FileTree`, which lives in `Window`.
#[derive(Default)]
pub struct TreeCache {
    pub listings: HashMap<PathBuf, DirListing>,
    /// Directories with a listing in flight. Shared for the same reason: two
    /// windows expanding one folder is one listing, asked for once.
    pub loading: HashSet<PathBuf>,
}

impl TreeCache {
    /// Whether this path is a folder, according to what the disk has already
    /// said — never by asking it again. The listing that holds the row is the
    /// listing that put the row on screen, so a path the user can point at is
    /// a path this can answer for.
    ///
    /// One listing scanned, and only when the parent's is in hand: the cost is
    /// the size of one open folder, not of the project.
    pub fn is_dir(&self, path: &Path) -> bool {
        if self.listings.contains_key(path) {
            return true;
        }
        path.parent()
            .and_then(|parent| self.listings.get(parent))
            .map(|listing| {
                listing
                    .entries
                    .iter()
                    .any(|entry| entry.is_dir && entry.path == path)
            })
            .unwrap_or(false)
    }
}

/// One window's view of the tree: which folders it shows, which are open, and
/// what is picked. Per window, like the tabs and the sidebar's shape — two
/// windows are two places you are working, and one of them expanding a folder
/// is not the other one saying anything.
#[derive(Default, Clone)]
pub struct FileTree {
    /// Every folder the sidebar shows at the top level, in the order they were
    /// added — the workspace first, then whatever the user promoted or a locate
    /// had to reach for. They are roots side by side rather than one tree with
    /// guests, so one flatten and one virtualized list still covers the screen.
    pub roots: Vec<PathBuf>,
    pub expanded: HashSet<PathBuf>,
    /// Everything selected, sorted and unique. Sorted because `Path`'s order is
    /// component-wise, which puts a folder immediately before everything under
    /// it — that is what makes both "is this row selected" a binary search and
    /// [`FileTree::targets`] a single pass.
    pub selected: Vec<PathBuf>,
    /// Where a shift-click measures its run from: the row the last plain or
    /// ctrl-click landed on.
    pub anchor: Option<PathBuf>,
    /// A path the panel should scroll into view. Set by a locate and cleared by
    /// the panel once the row exists — the ancestors are still being listed
    /// when the request is made, so there is nothing to scroll to yet.
    pub reveal: Option<PathBuf>,
}

/// One flattened, visible row. Built each frame from `expanded`, so it costs
/// only what the user has actually opened.
///
/// The entry is *borrowed* from the listing it came from: a row is a place in a
/// list, not a copy of a file, and copying the path and the name of everything
/// expanded was two allocations a row on every frame of every window — a
/// quarter of a millisecond at a couple of thousand rows, spent to arrive back
/// at what the cache already held. Only a root's own row is synthesised, and
/// only roots pay for one.
pub struct Row<'a> {
    pub entry: std::borrow::Cow<'a, FsEntry>,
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

impl FileTree {
    /// Show this folder and nothing else. The listings are not cleared: they
    /// are a cache of what the disk said, shared with every other window, and
    /// one window changing what it looks at is not a reason to make another
    /// re-read a folder it is still showing.
    pub fn reset(&mut self, root: PathBuf) {
        self.expanded.clear();
        self.selected.clear();
        self.anchor = None;
        self.reveal = None;
        self.expanded.insert(root.clone());
        self.roots = vec![root];
    }

    pub fn is_selected(&self, path: &Path) -> bool {
        self.selected
            .binary_search_by(|p| p.as_path().cmp(path))
            .is_ok()
    }

    /// Apply a click to the selection. Everything a command later acts on comes
    /// out of here, so the three gestures live in one place rather than in the
    /// panel that happens to draw the rows.
    pub fn select(&mut self, path: PathBuf, mode: SelectMode, cache: &TreeCache) {
        match mode {
            SelectMode::Replace => {
                self.selected.clear();
                self.selected.push(path.clone());
                self.anchor = Some(path);
            }
            SelectMode::Toggle => {
                match self.selected.binary_search_by(|p| p.as_path().cmp(&path)) {
                    Ok(index) => {
                        self.selected.remove(index);
                    }
                    Err(index) => self.selected.insert(index, path.clone()),
                }
                self.anchor = Some(path);
            }
            // A run is a run *on screen*, so it is measured in flattened rows
            // rather than in path order: the anchor stays put, so dragging the
            // shift-click about re-picks the run instead of growing it forever.
            SelectMode::Range => {
                let Some(anchor) = self.anchor.clone() else {
                    return self.select(path, SelectMode::Replace, cache);
                };
                let rows = self.rows(cache);
                let index = |wanted: &Path| rows.iter().position(|r| r.entry.path == wanted);
                let (Some(from), Some(to)) = (index(&anchor), index(&path)) else {
                    return self.select(path, SelectMode::Replace, cache);
                };
                let (first, last) = (from.min(to), from.max(to));
                self.selected = rows[first..=last]
                    .iter()
                    .map(|r| r.entry.path.clone())
                    .collect();
                self.selected.sort();
            }
        }
    }

    /// What a command should act on: the selection with everything an already
    /// selected folder covers dropped, so deleting `folder/` and `folder/a.rs`
    /// together is one delete, not two — the second of which would fail.
    pub fn targets(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for path in &self.selected {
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
        let roots = &self.roots;
        let covered = |path: &Path| roots.iter().any(|root| path.starts_with(root));
        self.expanded.retain(|dir| covered(dir));
        self.selected.retain(|path| covered(path));
        if self.anchor.as_deref().is_some_and(|a| !covered(a)) {
            self.anchor = None;
        }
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
        true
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
    pub fn is_shown(&self, path: &Path) -> bool {
        if self.is_root(path) {
            return true;
        }
        let mut current = path;
        while let Some(parent) = current.parent() {
            if !self.expanded.contains(parent) {
                return false;
            }
            if self.is_root(parent) {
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
        for dir in &self.expanded {
            if !self.is_root(dir) && self.is_shown(dir) {
                out.push(dir.clone());
            }
        }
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
            // itself rather than from the workspace above it.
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
    /// said `text-editor`, and which was which was a thing to remember rather
    /// than a thing to read — so they say `www/text-editor` and
    /// `Linux/text-editor` instead, and a third one under `Linux/old/` would
    /// say `old/text-editor` while the other two stayed as short as they can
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
            let label = tail(root, take);
            // Compared against the *same* number of components of every other
            // root: two roots are told apart by their tails, and a tail that
            // is nobody else's is as short as this one can be.
            let mine = self
                .roots
                .iter()
                .all(|other| other == root || tail(other, take) != label);
            if mine {
                return label;
            }
        }
        // Two roots that are the same path, which `add_root` does not allow —
        // or one with nothing to name it by. Either way the whole path says
        // the most that can be said.
        root.display().to_string()
    }

    /// Flatten the open subtree into display order, reading the shared cache
    /// for what each open directory contains.
    pub fn rows<'a>(&'a self, cache: &'a TreeCache) -> Vec<Row<'a>> {
        let mut out = Vec::new();
        // Every root carries a row of its own — the workspace included. It is a
        // folder like any other: it can be collapsed, selected, right-clicked
        // and acted on, which a title bar above the list could never be.
        for (index, root) in self.roots.iter().enumerate() {
            let expanded = self.expanded.contains(root);
            out.push(Row {
                entry: std::borrow::Cow::Owned(FsEntry {
                    path: root.clone(),
                    name: self.root_label(root),
                    is_dir: true,
                    // A root's own row is synthesised here rather than read
                    // from a listing, and answering this would be a stat per
                    // root per frame on the UI thread. Its children carry the
                    // mark; the root itself is where you pointed the editor.
                    is_link: false,
                }),
                depth: 0,
                expanded,
                loading: cache.loading.contains(root),
                root: index,
            });
            if expanded {
                self.push_rows(root, 1, index, cache, &mut out);
            }
        }
        out
    }

    fn push_rows<'a>(
        &'a self,
        dir: &Path,
        depth: usize,
        root: usize,
        cache: &'a TreeCache,
        out: &mut Vec<Row<'a>>,
    ) {
        let Some(listing) = cache.listings.get(dir) else {
            return;
        };
        for entry in &listing.entries {
            let expanded = entry.is_dir && self.expanded.contains(&entry.path);
            out.push(Row {
                entry: std::borrow::Cow::Borrowed(entry),
                depth,
                expanded,
                loading: cache.loading.contains(&entry.path),
                root,
            });
            if expanded {
                self.push_rows(&entry.path, depth + 1, root, cache, out);
            }
        }
    }
}

/// The last `take` named components of a path, as a row would show them:
/// `text-editor`, then `www/text-editor`, then `Data/www/text-editor`.
///
/// Only the named ones, so the leading `/` — and a Windows `C:\` — is never
/// one of them: they say nothing about which folder this is, and a label that
/// grew to `/` would be a label that grew for nothing.
fn tail(path: &Path, take: usize) -> String {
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

#[derive(Default)]
pub struct SearchState {
    pub query: String,
    /// What *Replace All* writes in place of each match.
    pub replacement: String,
    /// The folder searched, when it is not the whole workspace.
    pub scope: Option<PathBuf>,
    /// Match file names instead of file contents.
    pub names: bool,
    pub case_sensitive: bool,
    pub running: bool,
    /// Bumped per search so replies from a superseded query can be dropped.
    pub generation: u64,
    pub results: Vec<SearchHit>,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub struct SearchHit {
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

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
            .collect();
        (
            dir,
            DirListing {
                entries,
                error: None,
            },
        )
    }

    /// The user folder shows up beside the workspace, with a header row of its
    /// own, and without disturbing the project's rows.
    #[test]
    fn extra_root_gets_its_own_row() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing("/project", &[("src", true), ("main.rs", false)]);
        tree.reset(root.clone());
        cache.listings.insert(root, root_listing);

        let (user, user_listing) = listing("/user", &[("keymap.json", false)]);
        assert!(tree.add_root(user.clone(), false));
        // Adding the same folder twice must not stack two copies of it.
        assert!(!tree.add_root(user.clone(), false));
        cache.listings.insert(user.clone(), user_listing);

        let names: Vec<String> =
            tree.rows(&cache).iter().map(|r| r.entry.name.clone()).collect();
        // The workspace is a row too, with its contents indented under it.
        assert_eq!(names, ["project", "src", "main.rs", "user"]);
        assert_eq!(tree.rows(&cache)[1].depth, 1);

        tree.expanded.insert(user);
        let rows = tree.rows(&cache);
        assert_eq!(rows.last().unwrap().entry.name, "keymap.json");
        assert_eq!(rows.last().unwrap().depth, 1);
    }

    /// Collapsing the root hides its contents without touching the extra roots.
    #[test]
    fn the_root_row_collapses() {
        let mut tree = FileTree::default();
        let mut cache = TreeCache::default();
        let (root, root_listing) = listing("/project", &[("src", true)]);
        tree.reset(root.clone());
        cache.listings.insert(root.clone(), root_listing);
        tree.expanded.remove(&root);

        let names: Vec<String> =
            tree.rows(&cache).iter().map(|r| r.entry.name.clone()).collect();
        assert_eq!(names, ["project"]);
    }

    /// A folder swallows everything selected under it: one delete, not two.
    #[test]
    fn targets_drop_what_a_selected_folder_covers() {
        let mut tree = FileTree::default();
        tree.selected = vec![
            PathBuf::from("/p/folder"),
            PathBuf::from("/p/folder/deep/x.rs"),
            PathBuf::from("/p/folder/file.js"),
            PathBuf::from("/p/folderly/a.rs"),
            PathBuf::from("/p/other.rs"),
        ];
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

    /// The three click gestures, against the rows actually on screen.
    #[test]
    fn clicks_replace_toggle_and_range() {
        let mut tree = FileTree::default();
        let (root, root_listing) = listing("/p", &[("a.rs", false), ("b.rs", false), ("c.rs", false)]);
        let mut cache = TreeCache::default();
        tree.reset(root.clone());
        cache.listings.insert(root, root_listing);

        tree.select(PathBuf::from("/p/a.rs"), SelectMode::Replace, &cache);
        assert_eq!(tree.selected, [PathBuf::from("/p/a.rs")]);

        tree.select(PathBuf::from("/p/c.rs"), SelectMode::Toggle, &cache);
        assert_eq!(
            tree.selected,
            [PathBuf::from("/p/a.rs"), PathBuf::from("/p/c.rs")]
        );
        // Ctrl-clicking the same row again takes it back out.
        tree.select(PathBuf::from("/p/c.rs"), SelectMode::Toggle, &cache);
        assert_eq!(tree.selected, [PathBuf::from("/p/a.rs")]);
        assert!(!tree.is_selected(Path::new("/p/c.rs")));

        // The anchor is the last click — the run reaches back to it, and the
        // root row above `a.rs` is not in it.
        tree.select(PathBuf::from("/p/a.rs"), SelectMode::Replace, &cache);
        tree.select(PathBuf::from("/p/c.rs"), SelectMode::Range, &cache);
        assert_eq!(
            tree.selected,
            [
                PathBuf::from("/p/a.rs"),
                PathBuf::from("/p/b.rs"),
                PathBuf::from("/p/c.rs")
            ]
        );
        // Re-picking the run shrinks it rather than growing it.
        tree.select(PathBuf::from("/p/b.rs"), SelectMode::Range, &cache);
        assert_eq!(
            tree.selected,
            [PathBuf::from("/p/a.rs"), PathBuf::from("/p/b.rs")]
        );
    }

    /// Revealing walks up one path, and stops at the root that contains it.
    #[test]
    fn ancestors_stop_at_the_containing_root() {
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/home/user/.config/text-editor"), false);

        assert_eq!(
            tree.ancestors_within_roots(Path::new("/project/src/ui/menu.rs")),
            [
                PathBuf::from("/project"),
                PathBuf::from("/project/src"),
                PathBuf::from("/project/src/ui"),
            ]
        );
        // The user folder is its own root, not something under the workspace.
        assert_eq!(
            tree.ancestors_within_roots(Path::new("/home/user/.config/text-editor/keymap.json")),
            [PathBuf::from("/home/user/.config/text-editor")]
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
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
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
        let (root, root_listing) = listing("/text-editor", &[("user", true)]);
        tree.reset(root.clone());
        cache.listings.insert(root.clone(), root_listing);
        let (user, user_listing) = listing("/text-editor/user", &[("readme.md", false)]);
        assert!(tree.add_root(user.clone(), false));
        cache.listings.insert(user.clone(), user_listing);
        tree.expanded.insert(user.clone());

        let rows = tree.rows(&cache);
        let places: Vec<(usize, &Path, usize)> = rows
            .iter()
            .map(|row| (row.root, row.entry.path.as_path(), row.depth))
            .collect();
        assert_eq!(
            places,
            [
                (0, root.as_path(), 0),
                (0, user.as_path(), 1),
                (0, Path::new("/text-editor/user/readme.md"), 2),
                (1, user.as_path(), 0),
                (1, Path::new("/text-editor/user/readme.md"), 1),
            ]
        );
        // Two rows for one path, and no two rows that are the same place.
        let mut keys: Vec<(usize, &Path)> = places.iter().map(|(r, p, _)| (*r, *p)).collect();
        keys.sort();
        let before = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), before, "two rows cannot be one place");
    }

    /// Two checkouts of one project are two rows saying the same word. Each
    /// row says as much of the path above it as it takes to be told from the
    /// others, and no more.
    #[test]
    fn roots_that_share_a_name_say_where_they_are() {
        let name_of = |tree: &FileTree, path: &str| {
            tree.rows(&TreeCache::default())
                .into_iter()
                .find(|row| row.entry.path == PathBuf::from(path))
                .map(|row| row.entry.name.clone())
                .expect("no row for that root")
        };

        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/mnt/Data/www/text-editor"));
        assert_eq!(name_of(&tree, "/mnt/Data/www/text-editor"), "text-editor");

        // The second one arrives, and both rows grow by exactly one folder.
        tree.add_root(PathBuf::from("/mnt/Data/Software/Linux/text-editor"), false);
        assert_eq!(name_of(&tree, "/mnt/Data/www/text-editor"), "www/text-editor");
        assert_eq!(
            name_of(&tree, "/mnt/Data/Software/Linux/text-editor"),
            "Linux/text-editor"
        );

        // A root that is nobody else's name is left alone by both of them.
        tree.add_root(PathBuf::from("/home/tito/notes"), false);
        assert_eq!(name_of(&tree, "/home/tito/notes"), "notes");

        // A third with the same *parent* name too keeps going until it is its
        // own — and takes only the one that shares it along.
        tree.add_root(PathBuf::from("/backup/www/text-editor"), false);
        assert_eq!(
            name_of(&tree, "/mnt/Data/www/text-editor"),
            "Data/www/text-editor"
        );
        assert_eq!(
            name_of(&tree, "/backup/www/text-editor"),
            "backup/www/text-editor"
        );
        assert_eq!(
            name_of(&tree, "/mnt/Data/Software/Linux/text-editor"),
            "Linux/text-editor"
        );

        // And when the clash goes, the name goes back to being short.
        tree.remove_root(Path::new("/backup/www/text-editor"));
        tree.remove_root(Path::new("/mnt/Data/Software/Linux/text-editor"));
        assert_eq!(name_of(&tree, "/mnt/Data/www/text-editor"), "text-editor");
    }

    /// A folder the user has just asked for lands at the top, where the tree
    /// scrolls to; a session's roots come back in the order it wrote them.
    #[test]
    fn an_asked_for_root_lands_first() {
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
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
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/elsewhere"), false);
        for dir in ["/project/src", "/elsewhere/lib", "/elsewhere/lib/deep"] {
            tree.expanded.insert(PathBuf::from(dir));
        }
        tree.selected = vec![
            PathBuf::from("/elsewhere/lib/deep/file.rs"),
            PathBuf::from("/project/src/main.rs"),
        ];
        tree.selected.sort();
        tree.anchor = Some(PathBuf::from("/elsewhere/lib/deep/file.rs"));

        assert!(tree.remove_root(Path::new("/elsewhere")));
        assert_eq!(
            tree.expanded,
            [PathBuf::from("/project"), PathBuf::from("/project/src")]
                .into_iter()
                .collect()
        );
        assert_eq!(tree.selected, [PathBuf::from("/project/src/main.rs")]);
        assert_eq!(tree.anchor, None);

        // Promoted out of a root that stays: nothing left the screen, so
        // nothing it remembered is dropped.
        tree.add_root(PathBuf::from("/project/src"), false);
        assert!(tree.remove_root(Path::new("/project/src")));
        assert!(tree.expanded.contains(Path::new("/project/src")));
        assert_eq!(tree.selected, [PathBuf::from("/project/src/main.rs")]);
    }

    /// Only what is on screen is watched — never a whole tree.
    #[test]
    fn visible_dirs_are_roots_plus_expanded() {
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/user"), false);
        tree.expanded.insert(PathBuf::from("/project/src"));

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
        tree.expanded.insert(PathBuf::from("/project/src/ui"));
        tree.expanded.remove(&PathBuf::from("/project/src"));
        assert!(!tree.is_shown(Path::new("/project/src/ui")));
        assert_eq!(
            tree.visible_dirs(),
            [PathBuf::from("/project"), PathBuf::from("/user")]
        );

        // Collapsing the root takes everything under it off screen; the root's
        // own row stays, and so does its watch.
        tree.expanded.insert(PathBuf::from("/project/src"));
        tree.expanded.remove(&PathBuf::from("/project"));
        assert!(!tree.is_shown(Path::new("/project/src")));
        assert_eq!(
            tree.visible_dirs(),
            [PathBuf::from("/project"), PathBuf::from("/user")]
        );
    }
}
