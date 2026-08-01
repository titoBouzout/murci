//! File tree state. Directories are listed lazily, one level per expand, on the
//! fs worker — the UI thread never touches the filesystem.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FsEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DirListing {
    pub entries: Vec<FsEntry>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct FileTree {
    pub root: Option<PathBuf>,
    /// Folders shown beside the workspace — the user folder, today. They are
    /// roots rather than a second tree so one flatten and one virtualized list
    /// still covers everything on screen.
    pub extra_roots: Vec<PathBuf>,
    pub listings: HashMap<PathBuf, DirListing>,
    pub expanded: HashSet<PathBuf>,
    pub loading: HashSet<PathBuf>,
    pub selected: Option<PathBuf>,
}

/// One flattened, visible row. Built each frame from `expanded`, so it costs
/// only what the user has actually opened.
pub struct Row {
    pub entry: FsEntry,
    pub depth: usize,
    pub expanded: bool,
    pub loading: bool,
}

impl FileTree {
    pub fn reset(&mut self, root: PathBuf) {
        self.listings.clear();
        self.expanded.clear();
        self.loading.clear();
        self.extra_roots.clear();
        self.selected = None;
        self.expanded.insert(root.clone());
        self.root = Some(root);
    }

    /// Show a folder beside the workspace. Already-shown folders are a no-op,
    /// so asking twice does not stack two copies of it.
    pub fn add_root(&mut self, path: PathBuf) -> bool {
        if self.root.as_ref() == Some(&path) || self.extra_roots.contains(&path) {
            return false;
        }
        self.extra_roots.push(path);
        true
    }

    /// Every directory that is on screen, which is exactly the set worth
    /// watching for changes.
    pub fn visible_dirs(&self) -> Vec<PathBuf> {
        self.root
            .iter()
            .chain(self.extra_roots.iter())
            .cloned()
            .chain(self.expanded.iter().cloned())
            .collect()
    }

    /// The directories that must be open for `path` to be visible: its
    /// ancestors up to whichever root contains it, outermost first. Walking
    /// *up* one path, never down a tree, so revealing a file 20 levels deep
    /// costs 20 steps and 20 listings — not a traversal.
    pub fn ancestors_within_roots(&self, path: &Path) -> Vec<PathBuf> {
        let Some(root) = self
            .root
            .iter()
            .chain(self.extra_roots.iter())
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

    /// Flatten the open subtree into display order.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            self.push_rows(root, 0, &mut out);
        }
        // Extra roots carry their own header row: without one there would be no
        // way to tell where the workspace ends and the user folder begins.
        for extra in &self.extra_roots {
            let expanded = self.expanded.contains(extra);
            out.push(Row {
                entry: FsEntry {
                    path: extra.clone(),
                    name: display_name(extra),
                    is_dir: true,
                },
                depth: 0,
                expanded,
                loading: self.loading.contains(extra),
            });
            if expanded {
                self.push_rows(extra, 1, &mut out);
            }
        }
        out
    }

    fn push_rows(&self, dir: &Path, depth: usize, out: &mut Vec<Row>) {
        let Some(listing) = self.listings.get(dir) else {
            return;
        };
        for entry in &listing.entries {
            let expanded = entry.is_dir && self.expanded.contains(&entry.path);
            out.push(Row {
                entry: entry.clone(),
                depth,
                expanded,
                loading: self.loading.contains(&entry.path),
            });
            if expanded {
                self.push_rows(&entry.path, depth + 1, out);
            }
        }
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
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
        let (root, root_listing) = listing("/project", &[("src", true), ("main.rs", false)]);
        tree.reset(root.clone());
        tree.listings.insert(root, root_listing);

        let (user, user_listing) = listing("/user", &[("keymap.json", false)]);
        assert!(tree.add_root(user.clone()));
        // Adding the same folder twice must not stack two copies of it.
        assert!(!tree.add_root(user.clone()));
        tree.listings.insert(user.clone(), user_listing);

        let names: Vec<String> = tree.rows().iter().map(|r| r.entry.name.clone()).collect();
        assert_eq!(names, ["src", "main.rs", "user"]);

        tree.expanded.insert(user);
        let rows = tree.rows();
        assert_eq!(rows.last().unwrap().entry.name, "keymap.json");
        assert_eq!(rows.last().unwrap().depth, 1);
    }

    /// Revealing walks up one path, and stops at the root that contains it.
    #[test]
    fn ancestors_stop_at_the_containing_root() {
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/home/user/.config/text-editor"));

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

    /// Only what is on screen is watched — never a whole tree.
    #[test]
    fn visible_dirs_are_roots_plus_expanded() {
        let mut tree = FileTree::default();
        tree.reset(PathBuf::from("/project"));
        tree.add_root(PathBuf::from("/user"));
        tree.expanded.insert(PathBuf::from("/project/src"));

        let mut dirs = tree.visible_dirs();
        dirs.sort();
        dirs.dedup();
        assert_eq!(
            dirs,
            [
                PathBuf::from("/project"),
                PathBuf::from("/project/src"),
                PathBuf::from("/user")
            ]
        );
    }
}
