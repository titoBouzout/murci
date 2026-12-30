//! Every root folder the editor has ever been pointed at, in one file.
//!
//! `folders.json` is a JSON array of paths, and that is the whole format: a
//! list you can read, sort, paste into, or delete a line from with the editor
//! itself. Opening a folder adds it; nothing ever removes one behind your back,
//! because a project you have not touched this month is still a project. The
//! two ways to shorten the list are both explicit — edit the file, or ask for
//! the folders that no longer exist to be dropped — and what is taken off it
//! leaves the sidebar.
//!
//! It is not a session: `session.json` says what was open last time and is
//! rewritten on exit, this says where you work and outlives any window. Which
//! is also why it is not a setting — `settings.json` is preferences, and a list
//! that grows on its own does not belong in a file you hand-edit for taste.
//!
//! Every function here touches the filesystem, so none may be called from the
//! UI thread except the small synchronous read that the settings reload already
//! does for the keymap and the menus.

use std::path::{Path, PathBuf};

pub const FOLDERS: &str = "session/folders.json";

pub fn path() -> Option<PathBuf> {
    super::dir().map(|d| d.join(FOLDERS))
}

/// The list as it is on disk: sorted, without duplicates, and without the
/// entries that are not absolute paths, and what is wrong with it. One that
/// cannot be read is `last`, and is never written over (`save`). So is one that
/// is not there or blank, which may be a save half done: none is `[]`.
///
/// Sorted here rather than at each place that shows it, so the file, the menu
/// and what gets written back all agree on one order.
pub fn load(last: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let text = match path().map(std::fs::read_to_string) {
        Some(Ok(text)) => text,
        Some(Err(err)) if err.kind() != std::io::ErrorKind::NotFound => return (last.to_vec(), vec![format!("folders.json: {err}")]),
        _ => return (last.to_vec(), Vec::new()),
    };
    if super::jsonc::strip(&text).trim().is_empty() {
        return (last.to_vec(), Vec::new());
    }
    let raw: Vec<String> = match super::jsonc::from_str(&text) {
        Ok(raw) => raw,
        Err(err) => return (last.to_vec(), vec![format!("folders.json: {err}")]),
    };
    let mut out: Vec<PathBuf> = raw
        .into_iter()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .collect();
    sort(&mut out);
    (out, Vec::new())
}

/// Alphabetical by the path as it is written, which is the order the menu
/// shows and the order the file is written back in.
pub fn sort(folders: &mut Vec<PathBuf>) {
    folders.sort_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    folders.dedup();
}

pub fn save(folders: &[PathBuf]) -> Result<(), String> {
    super::ensure()?;
    let lines: Vec<String> = folders.iter().map(|p| p.display().to_string()).collect();
    let text = serde_json::to_string_pretty(&lines).map_err(|e| e.to_string())?;
    super::save_list(path(), &lines, &format!("{text}\n")).map(|_| ())
}

/// Held from reading the list to telling of it, so two folders opened at once do
/// not each write a list without the other.
static CHANGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The list as its file has it, or why nothing may be decided from it.
fn readable() -> Result<Vec<PathBuf>, String> {
    let (folders, errors) = load(&[]);
    errors.into_iter().next().map_or(Ok(folders), Err)
}

/// Add a folder and tell `then` of the list as it now stands. Already there means
/// nothing is written — this runs on every folder that is opened, and the
/// common case is one that has been opened before.
pub fn remember(folder: PathBuf, then: impl FnOnce(Vec<PathBuf>)) -> Result<(), String> {
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let mut folders = readable()?;
    if !folders.contains(&folder) {
        folders.push(folder);
        sort(&mut folders);
        save(&folders)?;
    }
    then(folders);
    Ok(())
}

/// A folder moved, and those under it: the list has their new names.
pub fn retarget(from: &Path, to: &Path, then: impl FnOnce(Vec<PathBuf>)) -> Result<(), String> {
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let was = readable()?;
    let mut folders: Vec<PathBuf> = was
        .iter()
        .map(|folder| match folder.strip_prefix(from) {
            Ok(rest) if rest.as_os_str().is_empty() => to.to_path_buf(),
            Ok(rest) => to.join(rest),
            Err(_) => folder.clone(),
        })
        .collect();
    sort(&mut folders);
    if folders != was {
        save(&folders)?;
    }
    then(folders);
    Ok(())
}

/// Drop the entries that are not folders any more — deleted, renamed, or on a
/// disk that is not mounted. One `is_dir` per entry, on a worker thread, and
/// only when the user asks for it.
pub fn clear_missing(then: impl FnOnce(Vec<PathBuf>)) -> Result<(), String> {
    // Asked while nobody waits for the list: a disk may take its time.
    let missing: Vec<PathBuf> = readable()?.into_iter().filter(|folder| !folder.is_dir()).collect();
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let folders = readable()?;
    let kept: Vec<PathBuf> = folders.iter().filter(|folder| !missing.contains(folder)).cloned().collect();
    if kept.len() != folders.len() {
        save(&kept)?;
    }
    then(kept);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The list is sorted and deduplicated wherever it came from, so the file,
    /// the menu and what is written back cannot disagree about the order.
    #[test]
    fn sorting_is_alphabetical_and_drops_duplicates() {
        let mut folders: Vec<PathBuf> = ["/z/project", "/a/project", "/z/project", "/m/x"]
            .iter()
            .map(PathBuf::from)
            .collect();
        sort(&mut folders);
        assert_eq!(
            folders,
            ["/a/project", "/m/x", "/z/project"]
                .iter()
                .map(PathBuf::from)
                .collect::<Vec<_>>()
        );
    }
}
