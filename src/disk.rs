//! Replacing a file's contents, with no moment in which it holds neither the
//! old text nor the new. Every write of a file that already means something
//! goes through here: a save, a settings file, the session.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The one name a file or folder is known by here, whatever it was reached
/// through: links, dots, a drive's letter for a share. Asks the disk.
pub fn real(path: &Path) -> io::Result<PathBuf> {
    #[allow(clippy::disallowed_methods)]
    std::fs::canonicalize(path).map(|path| spelled(&path))
}

/// The same for a name that is about to be given, or may be: the folders above
/// it by theirs, as far down as there are any, and the rest as it is written.
pub fn real_folder(path: &Path) -> PathBuf {
    let Some((held, there)) = path.ancestors().skip(1).find_map(|up| Some((up, real(up).ok()?))) else {
        return path.to_path_buf();
    };
    path.strip_prefix(held).map_or_else(|_| path.to_path_buf(), |rest| there.join(rest))
}

/// Do something Windows refuses for as long as anybody has what it is about
/// open: a virus scanner or an indexer has it for a moment, and what is still
/// refused after that is the answer.
pub fn patiently<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match attempt() {
            Err(why) if cfg!(windows) && is_in_use(&why) && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            done => return done,
        }
    }
}

/// Access denied, or a sharing violation, which `std` has no word for.
fn is_in_use(why: &io::Error) -> bool {
    why.kind() == io::ErrorKind::PermissionDenied || why.raw_os_error() == Some(32)
}

/// A whole path as other programs write and read it. Windows answers with its
/// own long form, `\\?\C:\…` and `\\?\UNC\machine\share\…`, which few of them
/// know. It is kept where nothing else says the name: `aux.rs`, or one ending
/// in a dot. However long the path is: `std` lengthens it for itself.
#[cfg(windows)]
pub fn spelled(path: &Path) -> PathBuf {
    use std::path::Component;
    let Some((short, long, rest)) = forms(path) else { return path.to_path_buf() };
    let mut names = Vec::new();
    for part in rest.components() {
        match part {
            Component::Normal(name) => names.push(name),
            Component::RootDir => {}
            // Dots mean nothing in the long form.
            _ => return path.to_path_buf(),
        }
    }
    // Asked of `dunce` a name at a time, which leaves the length out of it.
    let is_plain = |name: &&std::ffi::OsStr| {
        let alone = Path::new(r"\\?\C:\").join(name);
        dunce::simplified(&alone) != alone
    };
    let mut spelled = if names.iter().all(is_plain) { short } else { long }.into_os_string();
    for name in &names {
        spelled.push("\\");
        spelled.push(name);
    }
    if names.is_empty() {
        spelled.push("\\");
    }
    spelled.into()
}

/// How the drive or share a path is on is written, short and long, and what
/// is after it.
#[cfg(windows)]
fn forms(path: &Path) -> Option<(PathBuf, PathBuf, &Path)> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else { return None };
    // `C:a` is from wherever that drive was left.
    if !path.is_absolute() {
        return None;
    }
    let (short, long) = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            let drive = format!("{}:", (letter as char).to_ascii_uppercase());
            (PathBuf::from(&drive), PathBuf::from(format!(r"\\?\{drive}")))
        }
        Prefix::UNC(machine, share) | Prefix::VerbatimUNC(machine, share) => {
            let on = |start: &str| {
                let mut on = std::ffi::OsString::from(start);
                on.push(machine);
                on.push("\\");
                on.push(share);
                PathBuf::from(on)
            };
            (on(r"\\"), on(r"\\?\UNC\"))
        }
        _ => return None,
    };
    Some((short, long, parts.as_path()))
}

#[cfg(not(windows))]
pub fn spelled(path: &Path) -> PathBuf {
    path.to_path_buf()
}

/// Write `path` whole: beside it first, then renamed over it. A failure part
/// way through leaves the file as it was.
///
/// Written in place instead where a rename would lose something the file is:
/// a hard link, another owner, an access list, a device. And where the folder
/// refuses a new file, or the name cannot be renamed over (a bind mount).
pub fn replace(path: &Path, write: impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    let target = match real(path) {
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
    let moved = written.map(|()| match &held {
        Some(_) => take_over(&beside, &target),
        None => std::fs::rename(&beside, &target),
    });
    let drop_beside = || {
        let _ = crate::workers::delete::file(&beside);
    };
    match moved.inspect_err(|_| drop_beside())? {
        Ok(()) => Ok(()),
        // The new text is whole beside it until it is whole in its place.
        Err(_) => match std::fs::File::create(&target) {
            Ok(file) => through(&file, &write)
                .inspect(|()| drop_beside())
                .map_err(|why| io::Error::new(why.kind(), format!("{why}; what was to be saved is in {}", beside.display()))),
            // Windows may have taken the old one away before it gave up.
            Err(_) if !target.exists() => std::fs::rename(&beside, &target),
            Err(why) => {
                drop_beside();
                Err(why)
            }
        },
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

#[cfg(windows)]
fn replaceable(path: &Path, held: &std::fs::Metadata) -> bool {
    // One that cannot be asked is taken for one with no other name.
    held.is_file() && !crate::workers::check::has_other_names(path)
}

#[cfg(unix)]
fn take_over(new: &Path, old: &Path) -> io::Result<()> {
    std::fs::rename(new, old)
}

/// The new file takes the name of the old and all else it is: who may do what
/// with it, its other streams, when it was made. Refused, both are left there.
#[cfg(windows)]
fn take_over(new: &Path, old: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |path: &Path| {
        // As long as it is: this is not one of `std`'s, which see to that.
        let whole = forms(path).map_or_else(|| path.as_os_str().to_os_string(), |(_, long, rest)| {
            let mut whole = long.into_os_string();
            whole.push(rest.as_os_str());
            whole
        });
        whole.encode_wide().chain([0]).collect::<Vec<u16>>()
    };
    let (old, new) = (wide(old), wide(new));
    // SAFETY: both names end in a zero and outlive the call.
    match unsafe { ReplaceFileW(old.as_ptr(), new.as_ptr(), std::ptr::null(), 0, std::ptr::null(), std::ptr::null()) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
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

    /// What a file is beyond its text: who may read it, a stream beside it (the
    /// mark of a download is one), another name, being hidden.
    #[cfg(windows)]
    #[test]
    fn permissions_streams_and_other_names_survive() {
        use std::os::windows::fs::MetadataExt;
        let folder = folder("disk-windows");
        let path = folder.join("ünï a.txt");
        let run = |program: &str, args: &[&std::ffi::OsStr]| {
            let out = crate::workers::program::quiet(program).args(args).output().unwrap();
            assert!(out.status.success(), "{program}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let stream = PathBuf::from(format!("{}:mark", path.display()));
        std::fs::write(&path, "old").unwrap();
        std::fs::write(&stream, "kept").unwrap();
        let name = path.as_os_str();
        // Guests, by the number that is the same in every language.
        run("icacls", &[name, "/grant".as_ref(), "*S-1-5-32-546:(R)".as_ref()]);
        let access = run("icacls", &[name]);
        let made = std::fs::metadata(&path).unwrap().creation_time();
        write(&path, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(run("icacls", &[name]), access);
        assert_eq!(std::fs::read_to_string(&stream).unwrap(), "kept");
        assert_eq!(std::fs::metadata(&path).unwrap().creation_time(), made);

        run("attrib", &["+H".as_ref(), name]);
        write(&path, b"hidden").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hidden");
        assert_eq!(std::fs::metadata(&path).unwrap().file_attributes() & 2, 2, "still hidden");

        let hard = folder.join("hard");
        std::fs::hard_link(&path, &hard).unwrap();
        write(&path, b"both").unwrap();
        assert_eq!(std::fs::read_to_string(&hard).unwrap(), "both", "still one file");

        let mut access = std::fs::metadata(&hard).unwrap().permissions();
        access.set_readonly(true);
        std::fs::set_permissions(&hard, access.clone()).unwrap();
        assert!(write(&path, b"no").is_err(), "a read-only file is refused, not replaced");
        #[expect(clippy::permissions_set_readonly_false, reason = "Windows has no such thing as writable by all")]
        access.set_readonly(false);
        std::fs::set_permissions(&hard, access).unwrap();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2, "nothing left beside them");
    }

    /// Another program reading it without letting it be replaced: written where
    /// it is, or refused with the old text whole.
    #[cfg(windows)]
    #[test]
    fn a_file_somebody_has_open_is_written_or_left_whole() {
        use std::os::windows::fs::OpenOptionsExt;
        let folder = folder("disk-open");
        let path = folder.join("a.txt");
        for (shared, written) in [(0b111, true), (0b011, true), (0b001, false)] {
            std::fs::write(&path, "old").unwrap();
            let reader = std::fs::OpenOptions::new().read(true).share_mode(shared).open(&path).unwrap();
            assert_eq!(write(&path, b"new").is_ok(), written, "{shared:b}");
            drop(reader);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), if written { "new" } else { "old" }, "{shared:b}");
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_path_longer_than_windows_used_to_take_is_saved() {
        let root = folder("disk-deep");
        let deep = root.join(["a folder with a long name, once more"; 8].join("\\"));
        let path = deep.join("a.txt");
        write(&path, b"old").unwrap();
        assert!(path.as_os_str().len() > 260);
        write(&path, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_dir(&deep).unwrap().count(), 1);
        assert_eq!(real(&path).unwrap(), real(&root).unwrap().join(path.strip_prefix(&root).unwrap()));
    }

    #[cfg(windows)]
    #[test]
    fn a_name_is_written_as_others_write_it() {
        let long = format!(r"C:\{}", ["name"; 90].join("\\"));
        for (from, to) in [
            (r"\\?\C:\a\b.rs", r"C:\a\b.rs"),
            (r"\\?\UNC\nas\x\a\b.rs", r"\\nas\x\a\b.rs"),
            (r"\\?\UNC\wsl.localhost\Ubuntu\home", r"\\wsl.localhost\Ubuntu\home"),
            (r"\\?\UNC\nas\x\", r"\\nas\x\"),
            (r"\\?\c:\", r"C:\"),
            (r"c:/a//b/", r"C:\a\b"),
            (r"C:/a/aux.rs", r"\\?\C:\a\aux.rs"),
            (r"\\?\UNC\nas\x", r"\\nas\x\"),
            // The long form is all that says these.
            (r"\\?\C:\a\aux.rs", r"\\?\C:\a\aux.rs"),
            (r"\\?\UNC\nas\x\dot.", r"\\?\UNC\nas\x\dot."),
            // Not for us to say another way.
            (r"\\.\pipe\murci", r"\\.\pipe\murci"),
            (r"C:\a\..\b", r"C:\a\..\b"),
            (r"C:a", r"C:a"),
            (r"a\b", r"a\b"),
            ("", ""),
        ] {
            assert_eq!(spelled(Path::new(from)).as_os_str(), to, "{from}");
        }
        assert_eq!(spelled(Path::new(&format!(r"\\?\{long}"))), Path::new(&long), "however long");
    }

    /// A drive somebody gave a folder to is that folder, and a share by either
    /// of its names is one place.
    #[cfg(windows)]
    #[test]
    fn a_file_has_one_name_whatever_drive_or_share_it_is_reached_by() {
        let folder = real(&folder("disk-drives")).unwrap();
        let path = folder.join("a.txt");
        std::fs::write(&path, "").unwrap();
        let letter = ('G'..='Y').rev().map(|letter| format!("{letter}:")).find(|drive| !Path::new(&format!(r"{drive}\")).exists()).unwrap();
        let subst = |args: &[&std::ffi::OsStr]| assert!(crate::workers::program::quiet("subst").args(args).status().unwrap().success());
        subst(&[letter.as_ref(), folder.as_os_str()]);
        let through = real(Path::new(&format!(r"{letter}\a.txt")));
        subst(&[letter.as_ref(), "/D".as_ref()]);
        assert_eq!(through.unwrap(), path);

        // This machine's own disk as a share, for those who may.
        let shared = PathBuf::from(path.to_str().unwrap().replacen("C:", r"\\localhost\C$", 1));
        if shared.exists() {
            let found = real(&shared).unwrap();
            assert_eq!(found, shared);
            assert_eq!(real(&found).unwrap(), found);
            write(&found, b"over the share").unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "over the share");
            assert_eq!(real_folder(&shared.with_file_name("new")), shared.with_file_name("new"));
        }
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
