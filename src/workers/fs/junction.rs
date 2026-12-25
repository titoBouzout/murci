//! A link to a folder that anybody may make on Windows, where a symbolic one
//! asks for a right few have. npm, pnpm and the like fill a project with them.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};

use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT};
use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

/// Whether one can lead there: a whole path, on a drive of this machine.
fn can_lead_to(target: &Path) -> bool {
    matches!(target.components().next(), Some(Component::Prefix(on)) if matches!(on.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))) && target.is_absolute()
}

/// A link at `to` as the one at `from`, which is to a folder and says `target`.
pub fn copy(from: &Path, target: &Path, to: &Path) -> io::Result<()> {
    if can_lead_to(target) {
        return make(target, to);
    }
    std::os::windows::fs::symlink_dir(target, to).or_else(|refused| {
        // Said from the folder it is in, which a junction cannot do.
        let whole = from.parent().and_then(|dir| std::path::absolute(dir.join(target)).ok());
        match whole.filter(|whole| can_lead_to(whole)) {
            Some(whole) => make(&whole, to),
            None => Err(refused),
        }
    })
}

/// Make one at `at`, whether or not there is anything at `target`.
pub fn make(target: &Path, at: &Path) -> io::Result<()> {
    std::fs::create_dir(at)?;
    lead(target, at).inspect_err(|_| {
        // Nothing but the folder made above, empty.
        let _ = crate::workers::delete::empty_dir(at);
    })
}

fn lead(target: &Path, at: &Path) -> io::Result<()> {
    let target = crate::disk::spelled(target);
    // One that only the long form can say has it already.
    let shown = target.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    let wide = |text: &str| PathBuf::from(text).as_os_str().encode_wide().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let (real, shown) = (wide(&format!(r"\??\{shown}")), wide(&shown));
    let too_long = |_| io::Error::from(io::ErrorKind::InvalidFilename);
    let short = |n: usize| u16::try_from(n).map_err(too_long);
    // REPARSE_DATA_BUFFER: a tag, the length of what follows, where each of
    // the two names is, and the names with a zero after each.
    let mut data = Vec::new();
    data.extend(IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    data.extend(short(8 + real.len() + 2 + shown.len() + 2)?.to_le_bytes());
    data.extend([0; 2]);
    for number in [0, real.len(), real.len() + 2, shown.len()] {
        data.extend(short(number)?.to_le_bytes());
    }
    for name in [&real, &shown] {
        data.extend(name);
        data.extend([0; 2]);
    }
    let folder = std::fs::OpenOptions::new().write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(at)?;
    let mut written = 0;
    // SAFETY: the handle is open, and the size is the buffer's.
    let done = unsafe {
        DeviceIoControl(folder.as_raw_handle(), FSCTL_SET_REPARSE_POINT, data.as_ptr().cast(), data.len() as u32, std::ptr::null_mut(), 0, &mut written, std::ptr::null_mut())
    };
    match done {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_junction_leads_where_it_says_and_is_copied_as_one() {
        let root = crate::disk::real(crate::testing::temp_root()).unwrap().join(format!("junctions ünï {}", std::process::id()));
        let real = root.join("a folder");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("kept"), "x").unwrap();
        let one = root.join("one");
        make(&real, &one).unwrap();
        assert!(one.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&one).unwrap(), real);
        assert_eq!(std::fs::read_to_string(one.join("kept")).unwrap(), "x");
        assert_eq!(crate::disk::real(&one).unwrap(), real);
        assert!(make(&real, &one).is_err() && one.join("kept").exists(), "never over what is there");

        // Leading to nothing, round to where it is, and said from its folder.
        let nowhere = root.join("nowhere");
        copy(&one, &root.join("gone"), &nowhere).unwrap();
        assert_eq!(std::fs::read_link(&nowhere).unwrap(), root.join("gone"));
        copy(&one, &root, &root.join("round")).unwrap();
        assert!(root.join("round").join("round").join("one").join("kept").exists());
        copy(&one, Path::new("a folder"), &root.join("said")).unwrap();
        assert!(root.join("said").join("kept").exists());
        // Another machine's folder is no place for one.
        assert!(!can_lead_to(Path::new(r"\\nas\x")) && !can_lead_to(Path::new(r"C:a")) && !can_lead_to(Path::new(r"\a")));
        crate::workers::delete::dir_all(&root).unwrap();
    }
}
