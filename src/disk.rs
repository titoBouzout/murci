//! Replacing a file's contents, with no moment in which it holds neither the
//! old text nor the new. Every write of a file that already means something
//! goes through here: a save, a settings file, the session.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Write `path` whole: beside it first, then renamed over it. A failure part
/// way through leaves the file as it was.
///
/// Written in place instead where a rename would lose something the file is:
/// a hard link, another owner, an access list, a device. And where the folder
/// refuses a new file, or the name cannot be renamed over (a bind mount).
pub fn replace(path: &Path, write: impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    let target = match std::fs::canonicalize(path) {
        Ok(real) => real,
        // A link to nothing: writing through it makes the file it names.
        Err(_) if path.symlink_metadata().is_ok() => return in_place(path, &write),
        Err(_) => path.to_path_buf(),
    };
    let held = std::fs::metadata(&target).ok();
    if held.is_some() {
        // Renaming over a file asks nothing about whether it may be written.
        std::fs::OpenOptions::new().write(true).open(&target)?;
    }
    if held.as_ref().is_some_and(|held| !replaceable(&target, held)) {
        return in_place(&target, &write);
    }
    let Some((beside, file)) = beside(&target) else {
        return in_place(&target, &write);
    };
    if let Some(held) = &held
        && !dress(&file, held)
    {
        drop(file);
        let _ = crate::workers::delete::file(&beside);
        return in_place(&target, &write);
    }
    let written = through(&file, &write).and_then(|()| file.sync_all());
    drop(file);
    let moved = written.map(|()| std::fs::rename(&beside, &target));
    if !matches!(moved, Ok(Ok(()))) {
        let _ = crate::workers::delete::file(&beside);
    }
    match moved? {
        Ok(()) => Ok(()),
        Err(_) => in_place(&target, &write),
    }
}

/// [`replace`] with bytes in hand, making the folder it goes in.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    replace(path, |out| out.write_all(bytes)).map_err(|e| format!("{}: {e}", path.display()))
}

fn in_place(path: &Path, write: &impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    through(&std::fs::File::create(path)?, write)
}

fn through(file: &std::fs::File, write: &impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    // Measured over 53 MB of rope chunks: 49.9 ms at the default 8 KB, 38.8 at
    // 256 KB, no better at a megabyte.
    let mut out = io::BufWriter::with_capacity(256 * 1024, file);
    write(&mut out)?;
    out.flush()
}

/// A new, empty file in the same folder, so the rename stays on one disk.
fn beside(target: &Path) -> Option<(PathBuf, std::fs::File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let folder = target.parent()?;
    let name = format!(".murci-save-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = folder.join(name);
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).ok()?;
    Some((path, file))
}

#[cfg(unix)]
fn replaceable(path: &Path, held: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    held.is_file() && held.nlink() == 1 && !has_attributes(path)
}

#[cfg(not(unix))]
fn replaceable(_path: &Path, held: &std::fs::Metadata) -> bool {
    held.is_file()
}

/// Access lists and the like, which a new file would not carry. The security
/// label is not counted: the folder gives a new file its own.
#[cfg(target_os = "linux")]
fn has_attributes(path: &Path) -> bool {
    let mut names = [0u8; 4096];
    match rustix::fs::listxattr(path, &mut names[..]) {
        Ok(len) => names[..len]
            .split(|byte| *byte == 0)
            .any(|name| !name.is_empty() && name != b"security.selinux"),
        Err(err) => err != rustix::io::Errno::NOTSUP,
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn has_attributes(_path: &Path) -> bool {
    false
}

/// Give the new file the old one's owner and permissions, or say it cannot be.
fn dress(file: &std::fs::File, held: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(now) = file.metadata() else { return false };
        if (now.uid(), now.gid()) != (held.uid(), held.gid())
            && std::os::unix::fs::fchown(file, Some(held.uid()), Some(held.gid())).is_err()
        {
            return false;
        }
    }
    file.set_permissions(held.permissions()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::temp_path;

    fn folder(name: &str) -> PathBuf {
        let folder = temp_path(name);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    /// The failure this exists for: the text stops half way and the old file
    /// is still there, with nothing left beside it.
    #[test]
    fn a_write_that_fails_leaves_the_file_as_it_was() {
        let folder = folder("disk-fails");
        let path = folder.join("a.txt");
        std::fs::write(&path, "old").unwrap();
        let failed = replace(&path, |out| {
            out.write_all(b"ne")?;
            Err(io::Error::other("disk full"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
    }

    #[test]
    fn a_file_that_is_not_there_is_made() {
        let path = folder("disk-new").join("deep/a.txt");
        write(&path, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
    }

    #[cfg(unix)]
    #[test]
    fn links_and_permissions_survive() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let folder = folder("disk-links");
        let (real, link, hard) = (folder.join("real"), folder.join("link"), folder.join("hard"));
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink("real", &link).unwrap();
        write(&link, b"through the link").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "through the link");
        assert_eq!(std::fs::metadata(&real).unwrap().mode() & 0o777, 0o750);

        std::fs::hard_link(&real, &hard).unwrap();
        write(&real, b"both").unwrap();
        assert_eq!(std::fs::read_to_string(&hard).unwrap(), "both", "still one file");

        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o444)).unwrap();
        if std::fs::OpenOptions::new().write(true).open(&real).is_err() {
            assert!(write(&real, b"no").is_err(), "a read-only file is refused, not replaced");
        }
    }
}
