//! Keeping what a refresh of the definitions downloaded. Shared with `build.rs`.

use std::io;
use std::path::{Path, PathBuf};

/// Copies `files`, all of them under `from`, to the same places under `into`, in
/// place of what was there: all of them, or what was there stays. `clear` takes a
/// folder away, if it is there.
pub fn harvest(from: &Path, into: &Path, files: &[PathBuf], clear: impl Fn(&Path) -> io::Result<()>) -> io::Result<()> {
    // What was downloaded is not what it was taken for.
    if files.is_empty() {
        return Err(io::Error::other(format!("there is nothing in it for {}", into.display())));
    }
    let (new, old) = (into.with_extension("new"), into.with_extension("old"));
    clear(&new)?;
    if let Err(why) = copy(from, &new, files) {
        return Err(clear(&new).err().unwrap_or(why));
    }
    let was_there = into.exists();
    if was_there {
        clear(&old)?;
        std::fs::rename(into, &old)?;
    }
    if let Err(why) = std::fs::rename(&new, into) {
        if was_there {
            std::fs::rename(&old, into)?;
        }
        return Err(why);
    }
    clear(&old)
}

fn copy(from: &Path, to: &Path, files: &[PathBuf]) -> io::Result<()> {
    for file in files {
        let target = to.join(file.strip_prefix(from).map_err(io::Error::other)?);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::copy(file, &target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refresh that fails leaves the definitions there were, and nothing beside them.
    #[test]
    fn what_cannot_all_be_kept_replaces_nothing() {
        let root = crate::testing::temp_path("harvest");
        let (from, into) = (root.join("from"), root.join("kept/Packages"));
        std::fs::create_dir_all(from.join("Pear")).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(into.join("old"), "old").unwrap();
        let (here, gone) = (from.join("Pear/new"), from.join("gone"));
        std::fs::write(&here, "new").unwrap();
        let clear = |folder: &Path| crate::disk::clear(folder).map_err(io::Error::other);
        for files in [vec![], vec![here.clone(), gone]] {
            assert!(harvest(&from, &into, &files, clear).is_err());
            assert_eq!(std::fs::read_to_string(into.join("old")).unwrap(), "old");
            assert_eq!(std::fs::read_dir(root.join("kept")).unwrap().count(), 1);
        }
        harvest(&from, &into, &[here], clear).unwrap();
        assert_eq!(std::fs::read_to_string(into.join("Pear/new")).unwrap(), "new");
        assert!(!into.join("old").exists());
        assert_eq!(std::fs::read_dir(root.join("kept")).unwrap().count(), 1);
    }
}
