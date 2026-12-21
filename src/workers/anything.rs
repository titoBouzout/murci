//! The files Go To Anything picks from: one walk per opening of the palette,
//! kept while it is up, and every name typed scored against all of it.
//!
//! The best of the whole tree is the answer, so nothing is cut off in walk
//! order; and a letter typed costs a pass over names in memory, not the disk.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};

use crate::state::action::Action;

/// Rows handed over. Past this nobody is reading, they are typing more.
const ROWS: usize = 1000;
/// How often the best so far is said while the walk is still going.
const SAY_EVERY: Duration = Duration::from_millis(80);

/// A name to look for, and the number its answers go out under.
pub type Ask = (u64, String);

struct File {
    path: String,
    /// Where the part under the folder walked starts: what is matched.
    from: usize,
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

fn run(rx: Receiver<Ask>, actions: Sender<Action>, roots: Vec<PathBuf>, ignore: Vec<String>) {
    let mut walk = roots
        .iter()
        .flat_map(|root| super::fs::files_under(root, &ignore).map(move |path| (root, path)))
        // An ended walk is asked again on every pass, and stays ended.
        .fuse();
    let mut walking = true;
    let mut files: Vec<File> = Vec::new();
    let mut asked: Option<Ask> = None;
    let mut best: Vec<(i32, usize)> = Vec::new();
    let mut scored = 0;
    let mut said = Instant::now();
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
            asked = Some(rx.try_iter().last().unwrap_or(ask));
            best.clear();
            scored = 0;
        }
        let before = files.len();
        for (root, path) in walk.by_ref().take(512) {
            let from = path.strip_prefix(root).ok().map_or(0, |rest| {
                path.as_os_str().len() - rest.as_os_str().len()
            });
            let path = path.to_string_lossy().into_owned();
            files.push(File { from: if path.is_char_boundary(from) { from } else { 0 }, path });
        }
        walking = files.len() == before + 512;
        let Some((generation, name)) = &asked else { continue };
        let until = files.len().min(scored + 8192);
        if scored == until && walking {
            continue;
        }
        for (at, file) in files.iter().enumerate().take(until).skip(scored) {
            if let Some(score) = crate::state::palette::score(name, &file.path[file.from..]) {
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
            let paths = best.iter().take(ROWS).map(|(_, at)| files[*at].path.clone()).collect();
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
        assert_eq!(found.first().map(String::as_str), root.join("deep/er/main.rs").to_str());
        assert_eq!(found.len(), ROWS);
        std::fs::write(root.join("later-main.rs"), "").unwrap();
        assert_eq!(ask(2, "er/main").len(), 1);
        assert!(ask(3, "zzz").is_empty());
    }
}
