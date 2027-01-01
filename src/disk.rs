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
    #[expect(clippy::disallowed_methods, reason = "this is what is to be called instead")]
    let real = std::fs::canonicalize(path)?;
    #[cfg(target_os = "macos")]
    if let Some(short) = from_the_root(&real).filter(|short| is_one(short, &real)) {
        return Ok(short);
    }
    Ok(spelled(&real))
}

/// Whether two names lead to one file or folder.
#[cfg(not(unix))]
pub fn is_one(one: &Path, other: &Path) -> bool {
    matches!((real(one), real(other)), (Ok(one), Ok(other)) if one == other)
}

/// By its number: two hard links are one file, and so is one on a disk mounted twice.
#[cfg(unix)]
pub fn is_one(one: &Path, other: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    matches!((one.metadata(), other.metadata()), (Ok(one), Ok(other)) if (one.dev(), one.ino()) == (other.dev(), other.ino()))
}

/// A Mac's root is two disks, and what may be written is on the second, whose
/// files have a name through each: this is the short one.
#[cfg(target_os = "macos")]
pub fn from_the_root(path: &Path) -> Option<PathBuf> {
    path.strip_prefix("/System/Volumes/Data").ok().map(|rest| Path::new("/").join(rest))
}

/// The name the thing itself has, a link included, where [`real`] says where
/// one leads. Other programs on a Mac write accents apart from their letters.
#[cfg(target_os = "macos")]
pub fn own_name(path: &Path) -> PathBuf {
    match path.is_symlink() {
        true => real_folder(path),
        false => real(path).unwrap_or_else(|_| path.to_path_buf()),
    }
}

/// What is directly in a folder, by the names [`real`] has for it. Some disks of
/// a Mac list accents apart from their letters and answer to them together.
pub fn listed(dir: &Path) -> io::Result<impl Iterator<Item = (std::ffi::OsString, std::fs::DirEntry)> + use<>> {
    #[cfg(target_os = "macos")]
    let mut is_apart: Option<bool> = None;
    Ok(std::fs::read_dir(dir)?.flatten().map(move |entry| {
        let name = entry.file_name();
        #[cfg(target_os = "macos")]
        if let Some(whole) = name.to_str().map(crate::state::haystack::composed).filter(|whole| **whole != *name)
            && !entry.file_type().is_ok_and(|kind| kind.is_symlink())
        {
            // All of a disk's are alike, so one is asked about.
            let answers = || real(&entry.path()).is_ok_and(|real| real.file_name() == Some(std::ffi::OsStr::new(&*whole)));
            if *is_apart.get_or_insert_with(answers) {
                return (whole.into_owned().into(), entry);
            }
        }
        (name, entry)
    }))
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

/// Take away whatever is there, if anything is.
pub fn clear(path: &Path) -> Result<(), String> {
    remove(path).map_err(|err| format!("{}: {err}", path.display()))
}

fn remove(path: &Path) -> std::io::Result<()> {
    match crate::workers::delete::any(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// Put `new` in the place of `folder`, which is there until the moment it is
/// not and comes back if `new` cannot be moved. It waits at `old` meanwhile, on
/// the same disk.
pub fn swap(folder: &Path, new: &Path, old: &Path, let_go: impl FnOnce()) -> Result<(), String> {
    let said = |err: std::io::Error| format!("{}: {err}", folder.display());
    clear(old)?;
    let aside = || match std::fs::rename(folder, old) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        moved => moved.map(|()| true),
    };
    let mut let_go = Some(let_go);
    let mut stop = || if let Some(let_go) = let_go.take() { let_go() };
    let was_there = aside()
        .or_else(|_| {
            stop();
            patiently(aside)
        })
        .map_err(said)?;
    // Just written, so a virus scanner may still be reading it.
    if let Err(why) = patiently(|| std::fs::rename(new, folder)) {
        return match was_there.then(|| std::fs::rename(old, folder)) {
            Some(Err(left)) => Err(format!("{}; what was there is in {}: {left}", said(why), old.display())),
            _ => Err(said(why)),
        };
    }
    // The folder of a program that runs can be moved on Windows, and not
    // deleted. What still cannot be is, the next time around.
    let gone = remove(old).or_else(|_| {
        stop();
        patiently(|| remove(old))
    });
    if let Err(why) = gone {
        complain!("left behind: {}: {why}", old.display());
    }
    Ok(())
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
/// Written over instead where a rename would lose something the file is: a hard
/// link, another owner, an access list. And where the folder refuses a new
/// file, or the name cannot be renamed over (a bind mount). The new text is
/// whole somewhere else all through that, and is left there if it fails.
pub fn replace(path: &Path, write: impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    let target = match real(path) {
        Ok(real) => real,
        // A link to nothing: writing through it makes the file it names.
        Err(_) if path.symlink_metadata().is_ok() => return through(&std::fs::File::create(path)?, &write),
        Err(_) => path.to_path_buf(),
    };
    let held = std::fs::metadata(&target).ok();
    let Some(held) = held else {
        let Ok((new, file)) = create_in(target.parent().unwrap_or(Path::new("")), false) else {
            return through(&std::fs::File::create(&target)?, &write);
        };
        return filled(&new, file, &write)
            .and_then(|()| patiently(|| std::fs::rename(&new, &target)).inspect_err(|_| discard(&new)))
            .map(|()| keep_name(&target));
    };
    // Renaming over a file asks nothing about whether it may be written.
    let open = std::fs::OpenOptions::new().write(true).open(&target)?;
    // A device holds no text to lose.
    if !held.is_file() {
        return through(&open, &write);
    }
    drop(open);
    let beside = match target.parent().map(|folder| create_in(folder, true)) {
        // Written over, the old text would go and the new not fit.
        Some(Err(why)) if matches!(why.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded) => return Err(why),
        beside => beside.and_then(Result::ok),
    };
    let replaces = beside.as_ref().is_some_and(|(new, file)| replaceable(&target, &held) && has_one_owner(new, &target) && dress(file, &target, &held));
    let (new, file) = match beside {
        Some(beside) => beside,
        None => create_in(&std::env::temp_dir(), true)?,
    };
    filled(&new, file, &write)?;
    if replaces && take_over(&new, &target).is_ok() {
        keep_name(&target);
        return Ok(());
    }
    let left = |why: io::Error| io::Error::new(why.kind(), format!("{why}; what was to be saved is in {}", new.display()));
    // It could be written a moment ago, so what refuses it now is passing.
    match patiently(|| std::fs::OpenOptions::new().write(true).truncate(true).open(&target)) {
        Ok(file) => through(&file, &write)
            .and_then(|()| on_the_disk(&file))
            .inspect(|()| discard(&new))
            .map_err(left),
        // Windows may have taken the old one away before it gave up.
        Err(_) if !target.exists() => patiently(|| std::fs::rename(&new, &target)).map_err(left),
        Err(why) => {
            discard(&new);
            Err(why)
        }
    }
}

/// The whole text in a file of its own, for another process to put in its
/// place. Whoever asks for it takes it away again, with [`discard`].
pub fn aside(write: impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<PathBuf> {
    let (path, file) = create_in(&std::env::temp_dir(), true)?;
    filled(&path, file, &write).map(|()| path)
}

/// The whole text in a file of our own and on the disk, or no such file.
fn filled(path: &Path, file: std::fs::File, write: &impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    let written = through(&file, write).and_then(|()| on_the_disk(&file));
    // Closed first: Windows deletes nothing that is open.
    drop(file);
    written.inspect_err(|_| discard(path))
}

/// Wait until it is there whatever becomes of the machine.
fn on_the_disk(file: &std::fs::File) -> io::Result<()> {
    match file.sync_all() {
        // A Mac is asked to empty the disk's own memory too, which some shares
        // cannot be asked: then for what every system has.
        #[cfg(target_os = "macos")]
        Err(why) if matches!(why.raw_os_error(), Some(libc::ENOTSUP | libc::ENOTTY | libc::EINVAL | libc::ENODEV)) => rustix::fs::fsync(file).map_err(io::Error::from),
        synced => synced,
    }
}

/// What is left behind costs its room and nothing else.
pub fn discard(path: &Path) {
    let _ = patiently(|| crate::workers::delete::file(path));
}

/// A rename is the folder's to remember, and it is asked to do it now. The text
/// is in its place by then: a disk that cannot be asked this fails no save.
#[cfg(unix)]
fn keep_name(path: &Path) {
    if let Some(Ok(folder)) = path.parent().map(std::fs::File::open) {
        let _ = folder.sync_all();
    }
}

/// Windows writes its names down by itself, and has no way to be asked.
#[cfg(windows)]
fn keep_name(_path: &Path) {}

/// [`replace`] with bytes in hand, making the folder it goes in.
pub fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    replace(path, |out| out.write_all(bytes)).map_err(|e| format!("{}: {e}", path.display()))
}

fn through(file: &std::fs::File, write: &impl Fn(&mut dyn Write) -> io::Result<()>) -> io::Result<()> {
    // Measured over 53 MB of rope chunks: 49.9 ms at the default 8 KB, 38.8 at
    // 256 KB, no better at a megabyte.
    let mut out = io::BufWriter::with_capacity(256 * 1024, file);
    write(&mut out)?;
    out.flush()
}

/// A new, empty file in this folder, for nobody else to read when `private`:
/// what it is a copy of may be secret.
fn create_in(folder: &Path, private: bool) -> io::Result<(PathBuf, std::fs::File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(".murci-save-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = folder.join(name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    // There a file takes the access of the folder it is in.
    #[cfg(windows)]
    let _ = private;
    let file = options.open(&path)?;
    Ok((path, file))
}

#[cfg(unix)]
fn replaceable(path: &Path, held: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // None at all: another program put its own in place as we asked.
    held.is_file() && held.nlink() < 2 && !has_attributes(path)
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

/// A name for Windows' own functions, as long as it is: `std`'s see to that.
#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let whole = forms(path).map_or_else(|| path.as_os_str().to_os_string(), |(_, long, rest)| {
        let mut whole = long.into_os_string();
        whole.push(rest.as_os_str());
        whole
    });
    whole.encode_wide().chain([0]).collect()
}

/// Whose a file is, as Windows says it.
#[cfg(windows)]
fn owner(path: &Path) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::Security::{GetFileSecurityW, OWNER_SECURITY_INFORMATION};
    let (path, mut said, mut long) = (wide(path), Vec::new(), 0);
    // Asked how long the answer is, and then for it.
    for _ in 0..2 {
        said.resize(long as usize, 0u8);
        // SAFETY: the name ends in a zero, and no more is written than there is room for.
        if unsafe { GetFileSecurityW(path.as_ptr(), OWNER_SECURITY_INFORMATION, said.as_mut_ptr().cast(), long, &mut long) } != 0 {
            return Ok(said);
        }
    }
    Err(io::Error::last_os_error())
}

/// Whether both are the same user's. What an administrator makes is all the
/// administrators'; one that cannot be asked is taken for the same.
#[cfg(windows)]
fn has_one_owner(new: &Path, old: &Path) -> bool {
    !matches!((owner(new), owner(old)), (Ok(new), Ok(old)) if new != old)
}

/// [`dress`] sees to it.
#[cfg(not(windows))]
fn has_one_owner(_new: &Path, _old: &Path) -> bool {
    true
}

/// The new file takes the name of the old and all else it is: who may do what
/// with it, its other streams, when it was made. Refused, both are left there.
#[cfg(windows)]
fn take_over(new: &Path, old: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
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

/// [`dress`] gives those to the new file.
#[cfg(all(unix, not(target_os = "linux")))]
fn has_attributes(_path: &Path) -> bool {
    false
}

/// What a file is on a Mac beyond its text, as much of it as `which` says.
#[cfg(target_os = "macos")]
pub fn copy_attributes(from: &std::fs::File, to: &std::fs::File, which: libc::copyfile_flags_t) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: two open files that outlive the call, and no state to keep.
    match unsafe { libc::fcopyfile(from.as_raw_fd(), to.as_raw_fd(), std::ptr::null_mut(), which) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// When it was made, and whether Finder shows it: neither is in what
/// [`copy_attributes`] copies without the times of the text.
#[cfg(target_os = "macos")]
fn keep_looks(file: &std::fs::File, held: &std::fs::Metadata) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::macos::fs::{FileTimesExt, MetadataExt};
    file.set_times(std::fs::FileTimes::new().set_created(held.created()?))?;
    let is_hidden = held.st_flags() & libc::UF_HIDDEN;
    // SAFETY: an open file and a number.
    if is_hidden != 0 && unsafe { libc::fchflags(file.as_raw_fd(), is_hidden) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Give the new file the old one's owner, permissions and, on a Mac, access
/// list, tags and other attributes, or say it cannot be.
fn dress(file: &std::fs::File, old: &Path, held: &std::fs::Metadata) -> bool {
    #[cfg(not(target_os = "macos"))]
    let _ = old;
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
    #[cfg(target_os = "macos")]
    {
        let Ok(old) = std::fs::File::open(old) else { return false };
        if copy_attributes(&old, file, libc::COPYFILE_ACL | libc::COPYFILE_XATTR).is_err() || keep_looks(file, held).is_err() {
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

    /// Whatever another program does with a file as it is saved, the text is in
    /// one of the places it has been given, or the old one is and it is said.
    #[cfg(windows)]
    #[test]
    fn a_file_moved_and_read_as_it_is_saved_is_not_lost() {
        let folder = folder("disk-moved");
        let is_over = std::sync::atomic::AtomicBool::new(false);
        let over = || is_over.load(std::sync::atomic::Ordering::Relaxed);
        std::thread::scope(|scope| {
            // As a virus scanner does, a little while with each file there is.
            scope.spawn(|| {
                while !over() {
                    for entry in std::fs::read_dir(&folder).unwrap().flatten() {
                        // Letting nobody else at it, as the worst of them do.
                        let held = std::os::windows::fs::OpenOptionsExt::share_mode(std::fs::OpenOptions::new().read(true), 0).open(entry.path());
                        std::thread::sleep(std::time::Duration::from_micros(300));
                        drop(held);
                        // Others have their turn, or nobody would ever write there.
                        std::thread::sleep(std::time::Duration::from_micros(300));
                    }
                }
            });
            for round in 0..400 {
                let (at, to) = (folder.join(format!("{round}.txt")), folder.join(format!("{round}-moved.txt")));
                std::fs::write(&at, "old").unwrap();
                let saving = scope.spawn({
                    let at = at.clone();
                    move || write(&at, b"new")
                });
                std::thread::sleep(std::time::Duration::from_micros(round % 100 * 200));
                let moved = crate::testing::rename(&at, &to);
                let said = saving.join().unwrap();
                let there: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|entry| entry.file_name()).collect();
                // Another program may hold it for as long as both of them ask.
                let texts: Vec<_> = [&at, &to].into_iter().filter_map(|path| patiently(|| std::fs::read_to_string(path)).ok()).collect();
                let is_there = texts.iter().any(|text| text == "new") || (said.is_err() && texts.iter().any(|text| text == "old"));
                if !is_there || there.iter().any(|name| name.to_string_lossy().starts_with(".murci")) {
                    is_over.store(true, std::sync::atomic::Ordering::Relaxed);
                    panic!("round {round}: moved {moved:?}, saved {said:?}, and there is {there:?} with {texts:?}");
                }
                for path in [&at, &to] {
                    let _ = patiently(|| crate::workers::delete::file(path));
                }
            }
            is_over.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    /// What a file is beyond its text on a Mac: Finder's tags, who may do what
    /// with it, when it was made, being hidden or locked.
    #[cfg(target_os = "macos")]
    #[test]
    fn what_finder_shows_of_a_file_survives() {
        use std::os::macos::fs::{FileTimesExt, MetadataExt};
        use std::os::unix::fs::MetadataExt as _;
        let folder = folder("disk-mac");
        let path = folder.join("ünï a.txt");
        std::fs::write(&path, "old").unwrap();
        let run = |program: &str, args: &[&str]| {
            let out = std::process::Command::new(program).args(args).arg(&path).output().unwrap();
            assert!(out.status.success(), "{program} {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        run("xattr", &["-w", "com.apple.metadata:_kMDItemUserTags", "red"]);
        run("chmod", &["+a", "everyone allow read"]);
        run("chflags", &["hidden"]);
        let made = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options().write(true).open(&path).unwrap().set_times(std::fs::FileTimes::new().set_created(made)).unwrap();
        let before = std::fs::metadata(&path).unwrap();
        for text in ["new", "newer"] {
            write(&path, text.as_bytes()).unwrap();
            let now = std::fs::metadata(&path).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
            assert_eq!(run("xattr", &["-p", "com.apple.metadata:_kMDItemUserTags"]).trim(), "red");
            assert!(run("ls", &["-le"]).contains("everyone allow read"));
            assert_eq!(now.st_flags(), before.st_flags());
            assert_eq!(now.created().unwrap(), made);
            assert!(now.modified().unwrap() > made);
            assert_ne!(now.ino(), before.ino(), "put in its place whole, and not written over");
        }
        run("chflags", &["uchg"]);
        assert!(write(&path, b"no").is_err(), "a locked file is refused");
        run("chflags", &["nouchg"]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "newer");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "nothing left beside it");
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

    /// A file with two names is written where it is, which empties it first: the
    /// new text is somewhere else until all of it is there.
    #[cfg(unix)]
    #[test]
    fn a_write_in_place_that_fails_loses_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let folder = folder("disk-in-place");
        let (path, other) = (folder.join("ledger.txt"), folder.join("same ledger.txt"));
        std::fs::write(&path, "ten coins").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::hard_link(&path, &other).unwrap();
        // Room for `times` whole texts, and then for half of one.
        let save = |times: usize| {
            let left = std::cell::Cell::new(times);
            replace(&path, |out| match left.get() {
                0 => {
                    out.write_all(b"twe")?;
                    Err(io::Error::other("disk full"))
                }
                more => {
                    left.set(more - 1);
                    out.write_all(b"twelve coins")
                }
            })
        };
        assert!(save(0).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "ten coins");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2, "nothing left beside them");

        let said = save(1).unwrap_err().to_string();
        let kept = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().path()).find(|path| said.contains(&path.display().to_string()));
        let kept = kept.expect("the message names the file that has the text");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "twelve coins");
        assert_eq!(std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777, 0o600);
        crate::workers::delete::file(&kept).unwrap();

        save(2).unwrap();
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "twelve coins");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
    }

    /// Nothing there is to be written down, and a device says so as some shares do.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_disk_that_cannot_empty_its_memory_is_written_to() {
        let device = std::fs::OpenOptions::new().write(true).open("/dev/null").unwrap();
        assert!(device.sync_all().is_err());
        on_the_disk(&device).unwrap();
    }

    /// Whoever writes it at the same time, a file is all of one text or all of
    /// the other, and nothing of ours stays beside it.
    #[cfg(unix)]
    #[test]
    fn a_file_two_programs_replace_at_once_is_one_of_their_texts() {
        let folder = folder("disk-raced");
        let (path, beside) = (folder.join("a.txt"), folder.join("theirs"));
        let texts = ["ours ".repeat(20_000), "theirs ".repeat(30_000)];
        std::fs::write(&path, &texts[1]).unwrap();
        let is_done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..40 {
                    std::fs::write(&beside, &texts[1]).unwrap();
                    std::fs::rename(&beside, &path).unwrap();
                }
            });
            // A third one reads all along: no text is ever half there.
            let reader = scope.spawn(|| {
                while !is_done.load(std::sync::atomic::Ordering::Relaxed) {
                    let now = std::fs::read_to_string(&path).unwrap();
                    if !texts.contains(&now) {
                        return Some(now.len());
                    }
                }
                None
            });
            let written = (0..40).try_for_each(|_| write(&path, texts[0].as_bytes()));
            is_done.store(true, std::sync::atomic::Ordering::Relaxed);
            written.unwrap();
            assert_eq!(reader.join().unwrap(), None, "bytes of a text that is not whole");
        });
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
