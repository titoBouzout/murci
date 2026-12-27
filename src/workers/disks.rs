//! Which disk a path is on, found without asking that disk: one that does not
//! answer must not hold up what is about another.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf, Prefix};

/// How many links are followed in one path, as the kernel bounds it.
const LINKS: usize = 40;

/// The mounts there are, each by where it is, and whether a network or another
/// program answers for it.
#[derive(Default)]
pub struct Disks {
    mounts: HashMap<PathBuf, bool>,
}

impl Disks {
    /// As a Mac has them. It answers from what it knows, without asking any disk.
    #[cfg(target_os = "macos")]
    pub fn now() -> Disks {
        // SAFETY: with nowhere to write, it only says how many there are.
        let many = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
        // Room for some that come in between.
        let mut held: Vec<libc::statfs> = Vec::with_capacity(usize::try_from(many).unwrap_or(0) + 8);
        let room = libc::c_int::try_from(held.capacity() * size_of::<libc::statfs>()).unwrap_or(0);
        // SAFETY: it writes no more than there is room for, and says how many it wrote.
        unsafe {
            let written = libc::getfsstat(held.as_mut_ptr(), room, libc::MNT_NOWAIT);
            held.set_len(usize::try_from(written).unwrap_or(0));
        }
        let mounts = held.iter().map(|disk| {
            let name: Vec<u8> = disk.f_mntonname.iter().map(|byte| *byte as u8).take_while(|byte| *byte != 0).collect();
            (PathBuf::from(<OsString as std::os::unix::ffi::OsStringExt>::from_vec(name)), disk.f_flags & libc::MNT_LOCAL as u32 == 0)
        });
        Disks { mounts: mounts.collect() }
    }

    /// Read from the kernel's own table on Linux. Elsewhere a path says itself
    /// what it is on: a drive or a share.
    #[cfg(not(target_os = "macos"))]
    pub fn now() -> Disks {
        let table = match cfg!(target_os = "linux") {
            true => std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(),
            false => String::new(),
        };
        Disks::from_table(&table)
    }

    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub(super) fn from_table(table: &str) -> Disks {
        let mounts = table.lines().filter_map(|line| {
            let (mount, about) = line.split_once(" - ")?;
            Some((unescaped(mount.split(' ').nth(4)?), is_remote(about.split(' ').next()?)))
        });
        Disks { mounts: mounts.collect() }
    }

    /// Where the disk holding `path` is mounted. Links are followed, since a
    /// link to a share is that share, but only those kept on a local disk:
    /// reading one asks the disk it is on. `link_of` does that, told which.
    pub fn of(&self, path: &Path, link_of: impl Fn(&Path, &Path) -> std::io::Result<PathBuf>) -> PathBuf {
        let mut at = PathBuf::new();
        let mut left: VecDeque<OsString> = parts(path).collect();
        let mut links = 0;
        while let Some(part) = left.pop_front() {
            match Path::new(&part).components().next() {
                Some(Component::ParentDir) => {
                    at.pop();
                    continue;
                }
                None | Some(Component::CurDir) => continue,
                // An absolute one takes the place of what there was.
                Some(_) => at.push(&part),
            }
            let (mount, remote) = self.mount_of(&at);
            if remote || mount == at || links == LINKS {
                continue;
            }
            if let Ok(target) = link_of(&mount, &at) {
                links += 1;
                at.pop();
                for part in parts(&target).collect::<Vec<_>>().into_iter().rev() {
                    left.push_front(part);
                }
            }
        }
        self.mount_of(&at).0
    }

    /// Whether another machine may change what is on it, unknown to this one.
    pub fn is_remote(&self, disk: &Path) -> bool {
        self.mount_of(disk).1
    }

    fn mount_of(&self, path: &Path) -> (PathBuf, bool) {
        if self.mounts.is_empty() {
            return by_name(path);
        }
        let found = path.ancestors().find_map(|dir| self.mounts.get_key_value(dir));
        found.map_or_else(Default::default, |(dir, remote)| (dir.clone(), *remote))
    }
}

fn parts(path: &Path) -> impl Iterator<Item = OsString> + '_ {
    path.components().map(|part| part.as_os_str().to_owned())
}

/// The table writes a space, a tab, a line break and a backslash in octal.
fn unescaped(field: &str) -> PathBuf {
    let mut bytes = Vec::with_capacity(field.len());
    let mut rest = field.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        let octal = (byte == b'\\')
            .then(|| after.get(..3))
            .flatten()
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok());
        match octal {
            Some(code) => {
                bytes.push(code);
                rest = &after[3..];
            }
            None => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

/// `fuseblk` is a local disk in a format the kernel leaves to a program.
fn is_remote(kind: &str) -> bool {
    let kinds = ["nfs", "cifs", "smb", "fuse.", "9p", "afs", "ceph", "glusterfs", "davfs", "autofs", "virtiofs"];
    kinds.iter().any(|remote| kind.starts_with(remote))
}

/// Whether a letter may be another machine's. Windows knows without asking it.
#[cfg(windows)]
fn is_mapped(drive: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE};
    let root: Vec<u16> = drive.as_os_str().encode_wide().chain([u16::from(b'\\'), 0]).collect();
    // SAFETY: the name ends in a zero.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    ![DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE].contains(&kind)
}

#[cfg(not(windows))]
fn is_mapped(_drive: &Path) -> bool {
    true
}

/// The disk a path says it is on, and whether that may be a network's: a share
/// is, and so may be anything under `/Volumes`, and a letter mapped to a share.
fn by_name(path: &Path) -> (PathBuf, bool) {
    let mut parts = path.components();
    match (parts.next(), parts.next(), parts.next()) {
        (Some(Component::Prefix(drive)), ..) => match drive.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                let drive = PathBuf::from(format!("{}:", letter as char));
                let is_remote = is_mapped(&drive);
                (drive, is_remote)
            }
            Prefix::UNC(machine, share) | Prefix::VerbatimUNC(machine, share) => {
                (PathBuf::from(r"\\").join(machine).join(share), true)
            }
            _ => (drive.as_os_str().into(), true),
        },
        (Some(Component::RootDir), Some(Component::Normal(volumes)), Some(Component::Normal(_)))
            if volumes == "Volumes" =>
        {
            (path.components().take(3).collect(), true)
        }
        _ => (PathBuf::from("/"), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(_disk: &Path, link: &Path) -> std::io::Result<PathBuf> {
        std::fs::read_link(link)
    }

    #[test]
    fn a_path_is_on_the_nearest_mount_above_it() {
        let disks = Disks::from_table(
            "1 0 8:1 / / rw - ext4 /dev/a rw\n\
             2 1 8:2 / /home rw,noatime shared:1 - btrfs /dev/b rw\n\
             3 1 0:9 / /mnt/my\\040nas rw - cifs //nas/x rw\n",
        );
        let on = |path: &str| disks.of(Path::new(path), read).to_string_lossy().into_owned();
        assert_eq!(on("/no/such/file"), "/");
        assert_eq!(on("/home/no-such/a"), "/home");
        assert_eq!(on("/homes/a"), "/");
        assert_eq!(on("/mnt/my nas/a/b"), "/mnt/my nas");
        assert_eq!(on("/mnt/my nas/../a"), "/");
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_is_this_machines_and_a_share_is_not() {
        let system = std::env::var_os("SystemDrive").unwrap();
        assert!(!is_mapped(Path::new(&system)));
        let free = ('G'..='Y').map(|letter| format!("{letter}:")).find(|drive| !Path::new(&format!(r"{drive}\")).exists()).unwrap();
        assert!(is_mapped(Path::new(&free)), "nothing is known of it");
        assert_eq!(by_name(Path::new(r"\\nas\x\a\b")), (PathBuf::from(r"\\nas\x"), true));
        assert_eq!(by_name(Path::new(r"\\?\UNC\nas\x\a")).0, PathBuf::from(r"\\nas\x"));
    }

    /// What a Mac has at any time, one of them kept by the system for homes on
    /// other machines, which is nobody's local disk.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_says_which_disks_are_its_own() {
        let disks = Disks::now();
        assert!(!disks.is_remote(&disks.of(crate::testing::temp_root(), read)));
        assert_eq!(disks.of(Path::new("/System/Volumes/Data/nobody"), read), Path::new("/System/Volumes/Data"));
        let homes = Path::new("/System/Volumes/Data/home");
        assert!(disks.is_remote(&disks.of(&homes.join("ann"), read)), "{:?}", disks.mounts);
        assert!(!disks.is_remote(&disks.of(Path::new("/Volumes/none/a"), read)), "a name of `/Volumes` says nothing by itself");
    }

    #[test]
    fn without_a_table_a_path_says_its_volume() {
        let disks = Disks::default();
        assert_eq!(disks.of(Path::new("/Volumes/Stick/a/b"), read), Path::new("/Volumes/Stick"));
        assert_eq!(disks.of(Path::new("/Users/a"), read), Path::new("/"));
    }

    /// The same where a path only says its volume, which is not asked.
    #[cfg(unix)]
    #[test]
    fn without_a_table_a_link_is_followed_too() {
        let root = crate::testing::temp_path("volume-links");
        std::fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink("/Volumes/Nas/deep", root.join("work")).unwrap();
        std::os::unix::fs::symlink("work/more", root.join("within")).unwrap();
        let disks = Disks::default();
        for (path, disk) in [("work/a", "/Volumes/Nas"), ("within/a", "/Volumes/Nas"), ("a", "/")] {
            assert_eq!(disks.of(&root.join(path), read), Path::new(disk), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_is_one_disk_however_it_is_written() {
        let disks = Disks::default();
        let on = |path: &str| disks.of(Path::new(path), read);
        assert_eq!(on(r"c:\a\b"), on(r"\\?\C:\x"));
        assert_ne!(on(r"C:\a"), on(r"E:\b"));
        assert_eq!(on(r"\\nas\x\a\b"), on(r"\\?\UNC\nas\x\c"));
        assert_ne!(on(r"\\nas\x\a"), on(r"\\nas\y\a"));
    }

    /// A folder linked from home to a share is the share.
    #[cfg(unix)]
    #[test]
    fn a_link_is_on_the_disk_it_points_at() {
        let root = crate::testing::temp_path("disk-links");
        std::fs::create_dir_all(root.join("share/deep")).unwrap();
        let root = crate::disk::real(&root).unwrap();
        std::os::unix::fs::symlink(root.join("share"), root.join("whole")).unwrap();
        std::os::unix::fs::symlink("whole/deep", root.join("within")).unwrap();
        std::os::unix::fs::symlink("round", root.join("round")).unwrap();
        let share = root.join("share");
        let disks = Disks { mounts: HashMap::from([("/".into(), false), (share.clone(), true)]) };
        assert_eq!(disks.of(&root.join("whole/deep/file"), read), share);
        assert_eq!(disks.of(&root.join("within/file"), read), share);
        assert_eq!(disks.of(&root.join("round/file"), read), Path::new("/"));
        assert_eq!(disks.of(&root.join("file"), read), Path::new("/"));
    }
}
