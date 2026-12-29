//! The files Go To Anything picks from: one walk per opening of the palette,
//! kept while it is up, and every name typed scored against all of it.
//!
//! The best of the whole tree is the answer, so nothing is cut off in walk
//! order; and a letter typed costs a pass over names in memory, not the disk.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};

use crate::state::action::Action;
use crate::state::progress::Work;

/// Rows handed over. Past this nobody is reading, they are typing more.
const ROWS: usize = 1000;
/// How often the best so far is said while the walk is still going.
pub(super) const SAY_EVERY: Duration = Duration::from_millis(80);

/// A name to look for, and the number its answers go out under.
pub type Ask = (u64, String);

/// Every file walked, a folder's name written once however many are in it: the
/// folders of a home are most of the text of the paths in it.
#[derive(Default)]
struct Listing {
    /// The files' names, one after the other.
    names: String,
    /// Where each file's name ends, from where its folder's begin.
    ends: Vec<u32>,
    folders: Vec<Folder>,
}

/// Files walked in a row out of one folder.
struct Folder {
    /// With the separator after it.
    path: Box<str>,
    /// Where the part under the folder walked starts: what is matched.
    from: usize,
    /// The first of its files, and where that one's name starts.
    first: usize,
    names: usize,
}

impl Listing {
    fn len(&self) -> usize {
        self.ends.len()
    }

    fn push(&mut self, root: &Path, path: &Path) {
        let text = path.to_string_lossy();
        let (folder, name) = text.split_at(text.rfind(std::path::is_separator).map_or(0, |at| at + 1));
        // A run ends too where what is counted from its start would not fit.
        let end = self.folders.last().filter(|run| *run.path == *folder).and_then(|run| {
            u32::try_from(self.names.len() - run.names + name.len()).ok()
        });
        let end = end.unwrap_or_else(|| {
            let from = path
                .strip_prefix(root)
                .map_or(0, |rest| path.as_os_str().len() - rest.as_os_str().len());
            self.folders.push(Folder {
                from: if folder.is_char_boundary(from) { from } else { 0 },
                path: folder.into(),
                first: self.ends.len(),
                names: self.names.len(),
            });
            u32::try_from(name.len()).expect("a file's name is short")
        });
        self.names.push_str(name);
        self.ends.push(end);
    }

    /// The files in `range`, each as its number, its folder and its name.
    fn files(&self, range: std::ops::Range<usize>) -> impl Iterator<Item = (usize, &Folder, &str)> {
        let mut run = self.folders.partition_point(|run| run.first <= range.start).saturating_sub(1);
        range.map(move |at| {
            while self.folders.get(run + 1).is_some_and(|next| next.first <= at) {
                run += 1;
            }
            let folder = &self.folders[run];
            let start = if at == folder.first { 0 } else { self.ends[at - 1] as usize };
            (at, folder, &self.names[folder.names + start..folder.names + self.ends[at] as usize])
        })
    }

    fn path(&self, at: usize) -> String {
        self.files(at..at + 1).map(|(_, folder, name)| format!("{}{name}", folder.path)).collect()
    }
}

/// Start a listing of `roots`. It ends, and is freed, when the sender goes.
pub fn spawn(actions: Sender<Action>, roots: Vec<PathBuf>, ignore: Vec<String>) -> Sender<Ask> {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("anything".into())
        .spawn(move || run(rx, actions, roots, ignore))
        .expect("spawn the anything worker");
    tx
}

/// A whole path as the name of a file in one of the folders walked, and which:
/// what is matched is the path from there.
fn under_a_root(name: String, roots: &[PathBuf]) -> (String, Option<&PathBuf>) {
    let found = roots.iter().filter_map(|root| Some((Path::new(&name).strip_prefix(root).ok()?, root)));
    match found.min_by_key(|(within, _)| within.as_os_str().len()) {
        Some((within, root)) => (within.to_string_lossy().into_owned(), Some(root)),
        None => (name, None),
    }
}

fn run(rx: Receiver<Ask>, actions: Sender<Action>, roots: Vec<PathBuf>, ignore: Vec<String>) {
    let mut walk = roots
        .iter()
        .flat_map(|root| super::fs::files_under(root, &ignore).map(move |path| (root, path)))
        // An ended walk is asked again on every pass, and stays ended.
        .fuse();
    let mut walking = true;
    let mut files = Listing::default();
    let mut text = String::new();
    // The folder a whole path was typed of, whose files are then the only ones.
    let mut asked: Option<(u64, String, Option<&PathBuf>)> = None;
    let mut best: Vec<(i32, usize)> = Vec::new();
    let mut scored = 0;
    let mut said = Instant::now();
    let mut task = Some(Work::new("Listing files").passing().once_slow(&actions));
    loop {
        // Idle with nothing left to walk; otherwise only a look.
        let next = match walking || asked.is_some() && scored < files.len() {
            true => match rx.try_recv() {
                Ok(ask) => Some(ask),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            },
            false => match rx.recv() {
                Ok(ask) => Some(ask),
                Err(_) => return,
            },
        };
        if let Some(ask) = next {
            // The last of a burst: the ones before it are names typed past.
            let (generation, name) = rx.try_iter().last().unwrap_or(ask);
            // Typed with either slash, on a system whose paths have the other.
            let name = if cfg!(windows) { name.replace('/', "\\") } else { name };
            let (name, under) = under_a_root(name, &roots);
            asked = Some((generation, name, under));
            best.clear();
            scored = 0;
        }
        let before = files.len();
        for (root, path) in walk.by_ref().take(512) {
            files.push(root, &path);
        }
        walking = files.len() == before + 512;
        match &mut task {
            Some(task) if walking => task.advance(0, || format!("{} files", files.len())),
            _ => task = None,
        }
        let Some((generation, name, under)) = &asked else { continue };
        let until = files.len().min(scored + 8192);
        if scored == until && walking {
            continue;
        }
        for (at, folder, file) in files.files(scored..until) {
            if under.is_some_and(|root| !Path::new(&*folder.path).starts_with(root)) {
                continue;
            }
            text.clear();
            text.push_str(&folder.path[folder.from..]);
            text.push_str(file);
            if let Some(score) = crate::state::palette::score(name, &text) {
                best.push((-score, at));
            }
        }
        scored = until;
        if best.len() > ROWS * 4 {
            best.select_nth_unstable(ROWS);
            best.truncate(ROWS);
        }
        let done = !walking && scored == files.len();
        if done || said.elapsed() >= SAY_EVERY {
            said = Instant::now();
            best.sort_unstable();
            let paths = best.iter().take(ROWS).map(|(_, at)| files.path(*at)).collect();
            if actions.send(Action::FilesNamed { generation: *generation, paths, done }).is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The best match is found wherever the walk comes to it, and a second
    /// name is answered from the listing.
    #[test]
    fn the_best_of_every_file_is_the_answer() {
        let root = crate::testing::temp_path("anything");
        std::fs::create_dir_all(root.join("deep/er")).unwrap();
        for n in 0..1500 {
            std::fs::write(root.join(format!("deep/m{n}ain{n}.rs")), "").unwrap();
        }
        std::fs::write(root.join("deep/er/main.rs"), "").unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let asks = spawn(tx, vec![root.clone()], Vec::new());
        let ask = |generation: u64, name: &str| {
            asks.send((generation, name.into())).unwrap();
            loop {
                match rx.recv_timeout(Duration::from_secs(20)).expect("an answer") {
                    Action::FilesNamed { generation: g, paths, done: true } if g == generation => return paths,
                    _ => {}
                }
            }
        };
        let found = ask(1, "main.rs");
        assert_eq!(found.first().map(Path::new), Some(root.join("deep/er/main.rs").as_path()));
        assert_eq!(found.len(), ROWS);
        std::fs::write(root.join("later-main.rs"), "").unwrap();
        assert_eq!(ask(2, "er/main").len(), 1);
        assert!(ask(3, "zzz").is_empty());
    }

    /// A folder come back to, files under the root itself, and a name of
    /// more than one byte a letter all read back as they were walked.
    #[test]
    fn a_listing_gives_back_the_paths_it_was_given() {
        let root = Path::new("/r/oot");
        let paths = ["/r/oot/a", "/r/oot/b.rs", "/r/oot/d/é", "/r/oot/d/f", "/r/oot/z", "/r/oot/d/g"];
        let mut listing = Listing::default();
        for path in paths {
            listing.push(root, Path::new(path));
        }
        let back: Vec<String> = (0..listing.len()).map(|at| listing.path(at)).collect();
        assert_eq!(back, paths);
        let matched: Vec<String> =
            listing.files(1..5).map(|(_, folder, name)| format!("{}{name}", &folder.path[folder.from..])).collect();
        assert_eq!(matched, ["b.rs", "d/é", "d/f", "z"]);
    }

    /// A path pasted whole is that file, and none of another folder's.
    #[test]
    fn a_whole_path_names_its_file() {
        let root = crate::testing::temp_path("whole");
        for name in ["one/src/plum.rs", "two/src/plum.rs"] {
            std::fs::create_dir_all(root.join(name).parent().unwrap()).unwrap();
            std::fs::write(root.join(name), "").unwrap();
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let asks = spawn(tx, vec![root.join("one"), root.join("two")], Vec::new());
        let wanted = root.join("two").join("src").join("plum.rs").to_string_lossy().into_owned();
        asks.send((1, wanted.clone())).unwrap();
        let found = loop {
            if let Action::FilesNamed { paths, done: true, .. } = rx.recv_timeout(Duration::from_secs(20)).unwrap() {
                break paths;
            }
        };
        assert_eq!(found, [wanted]);
    }
}
