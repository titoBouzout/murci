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
        self.selected = None;
        self.expanded.insert(root.clone());
        self.root = Some(root);
    }

    /// Flatten the open subtree into display order.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            self.push_rows(root, 0, &mut out);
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

#[derive(Default)]
pub struct SearchState {
    pub query: String,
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
