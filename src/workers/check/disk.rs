//! What a check asks a disk: what a folder holds, what one file is, and where a
//! file that is gone from its name is now. Nothing stays open afterwards.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;

/// Which file something is, whatever it is called. Only from a disk that never
/// gives one file's to another while it may still be remembered here.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Id {
    volume: u64,
    file: u128,
}

/// What a file was when it was looked at. Two that are equal are one file with
/// nothing written to it in between.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stamp {
    pub id: Option<Id>,
    pub is_dir: bool,
    /// Whether it has another name on the disk, as far as was asked: that one is
    /// still there when this one is deleted, and is not where it went.
    pub is_linked: bool,
    len: u64,
    written: u64,
}

impl Stamp {
    pub fn of_folder(id: Option<Id>) -> Stamp {
        Stamp::new(id, true, 0, 0)
    }

    /// A folder is written to whenever something in it comes or goes, which is
    /// said of that and not of the folder.
    fn new(id: Option<Id>, is_dir: bool, len: u64, written: u64) -> Stamp {
        match is_dir {
            true => Stamp { id, is_dir, is_linked: false, len: 0, written: 0 },
            false => Stamp { id, is_dir, is_linked: false, len, written },
        }
    }
}

/// A folder and what is directly in it.
pub struct Listing {
    pub id: Option<Id>,
    pub entries: HashMap<OsString, Stamp>,
}

/// Whether this says that nothing is there, rather than that it could not be asked.
pub fn is_missing(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

pub use here::{list, stamp, where_is};
#[cfg(windows)]
pub use here::has_other_names;

#[cfg(not(windows))]
mod here {
    use super::{Id, Listing, Stamp};
    use std::ffi::OsStr;
    use std::io;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};

    /// A number is given again as soon as its file is gone, so when it was made
    /// is part of which file it is.
    fn id_of(meta: &std::fs::Metadata) -> Option<Id> {
        let made = meta.created().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
        Some(Id { volume: meta.dev(), file: u128::from(meta.ino()) << 64 | u128::from(made.as_nanos() as u64) })
    }

    fn stamp_of(meta: &std::fs::Metadata) -> Stamp {
        let written = (meta.mtime() as u64).wrapping_mul(1_000_000_000).wrapping_add(meta.mtime_nsec() as u64);
        Stamp::new(id_of(meta), meta.is_dir(), meta.len(), written)
    }

    pub fn stamp(path: &Path) -> io::Result<Stamp> {
        let meta = std::fs::metadata(path)?;
        Ok(Stamp { is_linked: !meta.is_dir() && meta.nlink() > 1, ..stamp_of(&meta) })
    }

    /// What is in a folder, of which no more than `which` is asked about.
    pub fn list(dir: &Path, which: impl Fn(&OsStr, bool) -> bool) -> io::Result<Listing> {
        let is_wanted = |name: &OsStr, entry: &std::fs::DirEntry| which(name, entry.file_type().is_ok_and(|kind| kind.is_dir()));
        let entries = crate::disk::listed(dir)?
            .filter(|(name, entry)| is_wanted(name, entry))
            .filter_map(|(name, entry)| Some((name, stamp_of(&entry.metadata().ok()?))))
            .collect();
        Ok(Listing { id: stamp(dir)?.id, entries })
    }

    /// Linux opens no file by what it is.
    #[cfg(not(target_os = "macos"))]
    pub fn where_is(_: Id, _: &Path) -> Option<PathBuf> {
        None
    }

    /// Where a file is now, whatever it was called. `None` once it is deleted,
    /// and in the Trash it is: that is what deleting does.
    #[cfg(target_os = "macos")]
    pub fn where_is(id: Id, _: &Path) -> Option<PathBuf> {
        // Where the system has every file by its number.
        let numbered = Path::new("/.vol").join(id.volume.to_string()).join((id.file >> 64).to_string());
        let path = path_of(&numbered).ok()?;
        let is_binned = path.components().any(|part| part.as_os_str() == ".Trash" || part.as_os_str() == ".Trashes");
        (!is_binned && stamp(&path).ok()?.id == Some(id)).then_some(path)
    }

    /// `realpath` may answer with the number it was asked by.
    #[cfg(target_os = "macos")]
    fn path_of(file: &Path) -> io::Result<PathBuf> {
        use std::os::fd::AsRawFd;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::OpenOptionsExt;
        // Without reading it, so that its disk can be ejected meanwhile.
        let file = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_EVTONLY).open(file)?;
        let mut name = [0u8; libc::PATH_MAX as usize];
        // SAFETY: the file is open, and the system writes no more than `PATH_MAX`.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, name.as_mut_ptr()) } == -1 {
            return Err(io::Error::last_os_error());
        }
        let long = name.iter().position(|byte| *byte == 0).unwrap_or(name.len());
        crate::disk::real(Path::new(std::ffi::OsStr::from_bytes(&name[..long])))
    }
}

#[cfg(windows)]
mod here {
    use super::{Id, Listing, Stamp};
    use std::collections::HashMap;
    use std::ffi::{c_void, OsStr, OsString};
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::{Path, PathBuf};
    use std::ptr::{addr_of, null, null_mut};
    use windows_sys::Win32::Foundation::{ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        ExtendedFileIdType, FileIdExtdDirectoryInfo, FileIdInfo, FileStandardInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        GetVolumeInformationByHandleW, OpenFileById, FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_128,
        FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_EXTD_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_STANDARD_INFO,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    use windows_sys::Win32::System::SystemServices::FILE_SUPPORTS_OPEN_BY_FILE_ID;

    const SHARED: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

    /// Refuses nobody anything while it is open, but for a folder above it
    /// being renamed. No access at all still says what it is.
    fn open(path: &Path, access: u32) -> io::Result<File> {
        std::fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(SHARED)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
    }

    fn id_from(volume: u64, id: FILE_ID_128) -> Id {
        Id { volume, file: u128::from_le_bytes(id.Identifier) }
    }

    /// `None` from a disk that cannot find a file by its id: the ids FAT makes
    /// up are places on it, which the next file made there takes over.
    fn id_of(file: &File) -> Option<Id> {
        let mut flags = 0;
        // SAFETY: the handle is open, and what is not wanted may be null.
        let known = unsafe {
            GetVolumeInformationByHandleW(file.as_raw_handle(), null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0)
        };
        if known == 0 || flags & FILE_SUPPORTS_OPEN_BY_FILE_ID == 0 {
            return None;
        }
        raw_id(file)
    }

    fn raw_id(file: &File) -> Option<Id> {
        let mut info = FILE_ID_INFO::default();
        // SAFETY: the handle is open, and the size is that of what is written to.
        let said = unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo, (&raw mut info).cast::<c_void>(), size_of::<FILE_ID_INFO>() as u32)
        };
        (said != 0).then(|| id_from(info.VolumeSerialNumber, info.FileId))
    }

    /// Asked of the file and not of its folder, which NTFS tells of a write
    /// only once whoever is writing closes the file.
    pub fn stamp(path: &Path) -> io::Result<Stamp> {
        let file = open(path, 0)?;
        let meta = file.metadata()?;
        let stamp = Stamp::new(id_of(&file), meta.is_dir(), meta.file_size(), meta.last_write_time());
        Ok(Stamp { is_linked: !stamp.is_dir && names_of(&file) > 1, ..stamp })
    }

    pub fn has_other_names(path: &Path) -> bool {
        open(path, 0).is_ok_and(|file| names_of(&file) > 1)
    }

    fn names_of(file: &File) -> u32 {
        let mut info = FILE_STANDARD_INFO::default();
        // SAFETY: the handle is open, and the size is that of what is written to.
        let said = unsafe {
            GetFileInformationByHandleEx(file.as_raw_handle(), FileStandardInfo, (&raw mut info).cast::<c_void>(), size_of::<FILE_STANDARD_INFO>() as u32)
        };
        if said == 0 { 1 } else { info.NumberOfLinks }
    }

    pub fn list(dir: &Path, which: impl Fn(&OsStr, bool) -> bool) -> io::Result<Listing> {
        let folder = open(dir, FILE_LIST_DIRECTORY)?;
        let id = id_of(&folder);
        if let Some(id) = id
            && let Ok(mut entries) = with_ids(&folder, id.volume)
        {
            entries.retain(|name, stamp| which(name, stamp.is_dir));
            return Ok(Listing { id: Some(id), entries });
        }
        let entries = std::fs::read_dir(dir)?
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let meta = entry.metadata().ok()?;
                Some((entry.file_name(), Stamp::new(None, meta.is_dir(), meta.file_size(), meta.last_write_time())))
            })
            .filter(|(name, stamp)| which(name, stamp.is_dir))
            .collect();
        Ok(Listing { id, entries })
    }

    /// Everything in the folder in one question a buffer, ids included, where
    /// `read_dir` leaves those out and each would be a file to open.
    fn with_ids(folder: &File, volume: u64) -> io::Result<HashMap<OsString, Stamp>> {
        let mut entries = HashMap::new();
        // `u64`, for the alignment the records ask for.
        let mut buffer = vec![0u64; 8 * 1024];
        loop {
            let size = size_of_val(buffer.as_slice());
            // SAFETY: the handle is open for listing, and the size is the buffer's.
            let more = unsafe {
                GetFileInformationByHandleEx(folder.as_raw_handle(), FileIdExtdDirectoryInfo, buffer.as_mut_ptr().cast::<c_void>(), size as u32)
            };
            if more == 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                    true => Ok(entries),
                    false => Err(error),
                };
            }
            let mut at = 0;
            loop {
                // SAFETY: the records are the system's own, each at the offset
                // the one before it gives, and a name is as long as it says.
                let (record, name) = unsafe {
                    let record = buffer.as_ptr().cast::<u8>().add(at).cast::<FILE_ID_EXTD_DIR_INFO>();
                    let name = addr_of!((*record).FileName).cast::<u16>();
                    (&*record, std::slice::from_raw_parts(name, (*record).FileNameLength as usize / 2))
                };
                let name = OsString::from_wide(name);
                if name != "." && name != ".." {
                    let is_dir = record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
                    let id = id_from(volume, record.FileId);
                    entries.insert(name, Stamp::new(Some(id), is_dir, record.EndOfFile as u64, record.LastWriteTime as u64));
                }
                if record.NextEntryOffset == 0 {
                    break;
                }
                at += record.NextEntryOffset as usize;
            }
        }
    }

    /// Where a file that was at `from` is on that disk now. `None` once it is
    /// deleted, and in the recycle bin it is: that is what deleting does.
    pub fn where_is(id: Id, from: &Path) -> Option<PathBuf> {
        let near = from.ancestors().skip(1).find_map(|above| open(above, 0).ok())?;
        let wanted = FILE_ID_DESCRIPTOR {
            dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: ExtendedFileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 { ExtendedFileId: FILE_ID_128 { Identifier: id.file.to_le_bytes() } },
        };
        // SAFETY: the hint is an open handle and the descriptor says its size.
        let found = unsafe { OpenFileById(near.as_raw_handle(), &wanted, 0, SHARED, null(), FILE_FLAG_BACKUP_SEMANTICS) };
        if found == INVALID_HANDLE_VALUE {
            return None;
        }
        // SAFETY: just opened, and nobody else's.
        let found = unsafe { File::from_raw_handle(found) };
        // The folder above may be on another disk than the file was.
        if raw_id(&found) != Some(id) {
            return None;
        }
        let path = path_of(&found)?;
        let is_binned = path.components().any(|part| part.as_os_str().eq_ignore_ascii_case("$Recycle.Bin"));
        (!is_binned).then_some(path)
    }

    fn path_of(file: &File) -> Option<PathBuf> {
        let mut name = vec![0u16; 512];
        loop {
            // SAFETY: the handle is open, and the size is the buffer's.
            let long = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), name.as_mut_ptr(), name.len() as u32, 0) } as usize;
            match long {
                0 => return None,
                // What it needs, where that is more than there was.
                _ if long > name.len() => name.resize(long, 0),
                _ => return Some(crate::disk::spelled(Path::new(&OsString::from_wide(&name[..long])))),
            }
        }
    }
}
