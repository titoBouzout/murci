//! Filesystem worker: directory listing, file IO, watching and project search.
//! The UI thread never calls into `std::fs` — every request here is
//! fire-and-forget and comes back as an `Action`.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use ignore::WalkBuilder;
use notify::RecursiveMode;
use ropey::Rope;
use notify_debouncer_full::{new_debouncer, DebounceEventResult};

use crate::state::action::Action;
use crate::state::filetree::{DirListing, FsEntry, SearchHit};

pub enum FsRequest {
    ListDir(PathBuf),
    ReadFile(PathBuf),
    WriteFile(PathBuf, Rope),
    Watch(PathBuf),
    Unwatch(PathBuf),
    UnwatchAll,
    Create { path: PathBuf, dir: bool },
    Rename { from: PathBuf, to: PathBuf },
    Remove(PathBuf),
    Search {
        root: PathBuf,
        query: String,
        case_sensitive: bool,
        generation: u64,
    },
}

#[derive(Clone)]
pub struct FsHandle {
    tx: Sender<FsRequest>,
}

impl FsHandle {
    pub fn list_dir(&self, path: PathBuf) {
        let _ = self.tx.send(FsRequest::ListDir(path));
    }
    pub fn read_file(&self, path: PathBuf) {
        let _ = self.tx.send(FsRequest::ReadFile(path));
    }
    pub fn write_file(&self, path: PathBuf, text: Rope) {
        let _ = self.tx.send(FsRequest::WriteFile(path, text));
    }
    /// Watch one directory, and only that directory. Never recursive: a
    /// recursive watch on a deep tree walks it to install the watches, which is
    /// exactly the multi-second stall this editor refuses to have.
    pub fn watch(&self, path: PathBuf) {
        let _ = self.tx.send(FsRequest::Watch(path));
    }
    pub fn unwatch(&self, path: PathBuf) {
        let _ = self.tx.send(FsRequest::Unwatch(path));
    }
    /// Drop every watch — the workspace changed, so none of them still matter.
    pub fn unwatch_all(&self) {
        let _ = self.tx.send(FsRequest::UnwatchAll);
    }
    pub fn create(&self, path: PathBuf, dir: bool) {
        let _ = self.tx.send(FsRequest::Create { path, dir });
    }
    pub fn rename(&self, from: PathBuf, to: PathBuf) {
        let _ = self.tx.send(FsRequest::Rename { from, to });
    }
    pub fn remove(&self, path: PathBuf) {
        let _ = self.tx.send(FsRequest::Remove(path));
    }
    pub fn search(&self, root: PathBuf, query: String, case_sensitive: bool, generation: u64) {
        let _ = self.tx.send(FsRequest::Search {
            root,
            query,
            case_sensitive,
            generation,
        });
    }
}

pub fn spawn(actions: Sender<Action>) -> FsHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("fs-worker".into())
        .spawn(move || run(rx, actions))
        .expect("spawn fs worker");
    FsHandle { tx }
}

fn run(rx: Receiver<FsRequest>, actions: Sender<Action>) {
    // Held for the life of the thread so watching keeps working.
    let watch_actions = actions.clone();
    let mut debouncer = new_debouncer(
        Duration::from_millis(250),
        None,
        move |res: DebounceEventResult| {
            if let Ok(events) = res {
                let mut paths: Vec<PathBuf> = events
                    .into_iter()
                    .flat_map(|e| e.event.paths.clone())
                    .collect();
                paths.sort();
                paths.dedup();
                if !paths.is_empty() {
                    let _ = watch_actions.send(Action::FsChanged(paths));
                }
            }
        },
    )
    .ok();
    // Watching the same directory twice would deliver every event twice.
    let mut watched: HashSet<PathBuf> = HashSet::new();

    while let Ok(req) = rx.recv() {
        match req {
            FsRequest::ListDir(path) => {
                let listing = list_dir(&path);
                let _ = actions.send(Action::DirListed { path, listing });
            }
            FsRequest::ReadFile(path) => match read_file(&path) {
                Ok(text) => {
                    let _ = actions.send(Action::FileLoaded { path, text });
                }
                Err(e) => {
                    let _ = actions.send(Action::Error(format!("{}: {e}", path.display())));
                }
            },
            FsRequest::WriteFile(path, text) => {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                // Stringifying the rope is O(n) — deliberately here, not on the
                // UI thread, which only paid for an O(1) clone.
                match std::fs::write(&path, text.to_string()) {
                    Ok(()) => {
                        let _ = actions.send(Action::FileSaved { path });
                    }
                    Err(e) => {
                        let _ =
                            actions.send(Action::Error(format!("save {}: {e}", path.display())));
                    }
                }
            }
            // One watch per visible directory, non-recursive. The set of
            // watches is therefore bounded by what the user has expanded, not
            // by the size of the tree, and installing one is O(1).
            FsRequest::Watch(path) => {
                if let Some(d) = debouncer.as_mut() {
                    // Drop any previous watch first: watching twice would
                    // deliver every event twice, and a directory that was
                    // deleted and recreated needs a fresh one anyway.
                    if watched.contains(&path) {
                        let _ = d.unwatch(&path);
                    }
                    match d.watch(&path, RecursiveMode::NonRecursive) {
                        Ok(()) => {
                            watched.insert(path);
                        }
                        Err(_) => {
                            watched.remove(&path);
                        }
                    }
                }
            }
            FsRequest::Unwatch(path) => {
                if let Some(d) = debouncer.as_mut() {
                    if watched.remove(&path) {
                        let _ = d.unwatch(&path);
                    }
                }
            }
            FsRequest::UnwatchAll => {
                if let Some(d) = debouncer.as_mut() {
                    for path in watched.drain() {
                        let _ = d.unwatch(&path);
                    }
                }
            }
            // File operations report back as an FsChanged for the containing
            // directory, which is the same path a change from outside takes.
            FsRequest::Create { path, dir } => {
                let result = if dir {
                    std::fs::create_dir_all(&path)
                } else {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    // create_new: never truncate a file that is already there.
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&path)
                        .map(|_| ())
                };
                match result {
                    Ok(()) => {
                        notify_parent(&actions, &path);
                        if !dir {
                            let _ = actions.send(Action::OpenPath(path));
                        }
                    }
                    Err(e) => {
                        let _ = actions.send(Action::Error(format!("{}: {e}", path.display())));
                    }
                }
            }
            FsRequest::Rename { from, to } => match std::fs::rename(&from, &to) {
                Ok(()) => {
                    notify_parent(&actions, &from);
                    notify_parent(&actions, &to);
                    let _ = actions.send(Action::Status(format!(
                        "renamed to {}",
                        to.file_name().unwrap_or_default().to_string_lossy()
                    )));
                }
                Err(e) => {
                    let _ = actions.send(Action::Error(format!("rename {}: {e}", from.display())));
                }
            },
            FsRequest::Remove(path) => {
                let is_dir = path.is_dir();
                let result = if is_dir {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                match result {
                    Ok(()) => {
                        notify_parent(&actions, &path);
                        let _ = actions.send(Action::Status(format!("deleted {}", path.display())));
                    }
                    Err(e) => {
                        let _ =
                            actions.send(Action::Error(format!("delete {}: {e}", path.display())));
                    }
                }
            }
            FsRequest::Search {
                root,
                query,
                case_sensitive,
                generation,
            } => {
                // A dedicated thread per search: a slow walk over a huge tree
                // must not delay directory listings or file opens.
                let actions = actions.clone();
                std::thread::spawn(move || search(&root, &query, case_sensitive, generation, actions));
            }
        }
    }
}

/// Report a path we just changed ourselves, so the tree refreshes without
/// waiting out the watcher's debounce. Same shape as a change from outside.
fn notify_parent(actions: &Sender<Action>, path: &Path) {
    let _ = actions.send(Action::FsChanged(vec![path.to_path_buf()]));
}

fn list_dir(dir: &Path) -> DirListing {
    let mut entries = Vec::new();
    let walker = WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        .git_ignore(true)
        .git_global(true)
        .parents(true)
        .build();

    for result in walker {
        let entry = match result {
            Ok(e) => e,
            Err(e) => {
                return DirListing {
                    entries,
                    error: Some(e.to_string()),
                }
            }
        };
        // The walker yields the root itself first.
        if entry.path() == dir {
            continue;
        }
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        entries.push(FsEntry {
            path: entry.path().to_path_buf(),
            name,
            is_dir,
        });
    }

    // Directories first, then case-insensitive by name.
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    DirListing {
        entries,
        error: None,
    }
}

fn read_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

const MAX_HITS: usize = 2000;
const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;

fn search(root: &Path, query: &str, case_sensitive: bool, generation: u64, actions: Sender<Action>) {
    if query.is_empty() {
        let _ = actions.send(Action::SearchResults {
            generation,
            hits: Vec::new(),
            done: true,
            truncated: false,
        });
        return;
    }
    let needle = if case_sensitive {
        query.to_string()
    } else {
        query.to_lowercase()
    };

    let mut total = 0usize;
    let mut batch: Vec<SearchHit> = Vec::new();
    let mut truncated = false;

    'walk: for result in WalkBuilder::new(root).hidden(false).build() {
        let Ok(entry) = result else { continue };
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if entry.metadata().map(|m| m.len()).unwrap_or(0) > MAX_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        // Skip binaries.
        if bytes.iter().take(8192).any(|b| *b == 0) {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        for (line_no, line) in text.lines().enumerate() {
            let haystack = if case_sensitive {
                line.to_string()
            } else {
                line.to_lowercase()
            };
            let mut from = 0;
            while let Some(idx) = haystack[from..].find(&needle) {
                let byte_col = from + idx;
                let col = line[..byte_col].chars().count();
                batch.push(SearchHit {
                    path: entry.path().to_path_buf(),
                    line: line_no,
                    col,
                    text: line.chars().take(300).collect(),
                });
                total += 1;
                if total >= MAX_HITS {
                    truncated = true;
                    break 'walk;
                }
                from = byte_col + needle.len().max(1);
                if from >= haystack.len() {
                    break;
                }
            }
        }
        if batch.len() >= 200 {
            if actions
                .send(Action::SearchResults {
                    generation,
                    hits: std::mem::take(&mut batch),
                    done: false,
                    truncated: false,
                })
                .is_err()
            {
                return;
            }
        }
    }

    let _ = actions.send(Action::SearchResults {
        generation,
        hits: batch,
        done: true,
        truncated,
    });
}
