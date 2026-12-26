//! Every deletion in the program, and the one filter they all pass.
//!
//! Nothing else calls `std::fs::remove_file`, `std::fs::remove_dir_all` or
//! `trash::delete` — not the file tree, not the syntax installer, not the ipc
//! socket cleanup, not a test tidying up after itself. A test at the bottom
//! reads the source and fails if one of them appears anywhere but here, which
//! is what makes this a filter rather than a convention: a new deletion cannot
//! be written that does not go through it, including one written years from
//! now by somebody who never read this file.
//!
//! That is deliberately stricter than "the paths the user can reach". The
//! deletions worth fearing are not the ones the user asked for — those were
//! confirmed twice — but the ones some *code* built out of a join onto an
//! empty string, a root that lost its prefix, a directory name that came back
//! blank. Those live in exactly the internal call sites it would be tempting
//! to leave unguarded.
//!
//! Cost: `canonicalize` and at most two `stat`s per deletion, on a worker,
//! against an operation that is already touching the disk.

use std::path::{Component, Path};

/// The paths this editor refuses to delete, however it was asked — no
/// preference, no dialog, no second confirmation that could talk it round.
///
/// These are not files somebody deletes and regrets. A delete that arrives
/// naming `/`, `/usr`, `$HOME` or the root of a mounted disk is a *path that
/// was built wrong*, and the file it was meant to name is not in danger from
/// refusing. So the message says that: the path looks wrong, rather than the
/// deletion being disallowed.
///
/// What it refuses, all of it decided from the path itself:
///
/// * the filesystem root, `/` or `C:\`;
/// * a directory directly under it — `/etc`, `/home`, `/mnt`. Nothing a person
///   edits lives at that depth, and everything the system needs does. Not so on
///   Windows, where a drive's root is where people keep things: there it is the
///   system's own folders, by name;
/// * *any* home directory, not only this account's — a directory sitting
///   directly in `/home`, `/Users`, `/var/home` or `C:\Users`. Everything *in* one is
///   deletable, as it must be; the folder is the account, and the account
///   next to ours is no more ours to delete than the system's;
/// * likewise a directory directly in `/mnt`, `/media`, `/run/media` or `/Volumes`: that
///   is where a whole disk is attached, and it is one whether or not it
///   happens to be mounted at this second;
/// * the root of a mounted filesystem, which is a top-level directory wearing
///   a longer name. Deleting one empties a disk while looking like deleting a
///   folder — the case with the least warning and the most in it.
///
/// The path is resolved before any of this, so it cannot be dodged by
/// reaching it through a symlinked directory — but the *last* component is
/// resolved only when it is not itself a symlink, because deleting a symlink
/// deletes the link and never what it points at (`remove_file` unlinks it,
/// `remove_dir_all` refuses it, and the trash moves it). A link is judged
/// where it lies, not by where it aims.
pub fn too_dangerous_to_delete(path: &Path) -> Option<String> {
    let real = &resolve(path);
    let real = &by_its_short_name(real);
    let looks_wrong = |what: &str| {
        Some(format!(
            "refusing to delete {}: {what}. That is a path built wrong, not a \
             file to delete",
            real.display()
        ))
    };
    if real.has_root() && !real.components().any(|c| matches!(c, Component::Normal(_))) {
        return looks_wrong("that is the filesystem root");
    }
    if is_the_systems(real) {
        return looks_wrong("that is a top-level system directory");
    }
    if std::env::home_dir().is_some_and(|home| crate::disk::real(&home).is_ok_and(|h| h == *real)) {
        return looks_wrong("that is your home directory");
    }
    if let Some(parent) = real.parent() {
        if holds_accounts(parent) {
            return looks_wrong("that is somebody's home directory");
        }
        if HOLDS_A_DISK.iter().any(|d| parent == Path::new(d)) {
            return looks_wrong("that is where a disk is attached");
        }
    }
    if is_mount_point(real) {
        return looks_wrong("that is where a disk is mounted");
    }
    None
}

/// A Mac's root is made of two disks, and what may be written is on the second:
/// `/Users` is `/System/Volumes/Data/Users`, and `/etc` a link to `/private/etc`.
#[cfg(target_os = "macos")]
fn by_its_short_name(real: &Path) -> std::path::PathBuf {
    let on_root = real.strip_prefix("/System/Volumes/Data").map_or_else(|_| real.to_path_buf(), |rest| Path::new("/").join(rest));
    on_root.strip_prefix("/private").map(|rest| Path::new("/").join(rest)).unwrap_or(on_root)
}

#[cfg(not(target_os = "macos"))]
fn by_its_short_name(real: &Path) -> std::path::PathBuf {
    real.to_path_buf()
}

/// Whether a path is one the system is made of, directly under a root.
#[cfg(unix)]
fn is_the_systems(real: &Path) -> bool {
    real.has_root() && real.components().filter(|c| matches!(c, Component::Normal(_))).count() == 1
}

#[cfg(windows)]
fn is_the_systems(real: &Path) -> bool {
    /// What Windows keeps at the root of every drive.
    const ON_EACH_DRIVE: [&str; 3] = ["$Recycle.Bin", "System Volume Information", "Recovery"];
    let is_at_root = real.parent().is_some_and(|parent| parent.parent().is_none());
    let name = real.file_name().unwrap_or_default();
    (is_at_root && ON_EACH_DRIVE.iter().any(|own| name.eq_ignore_ascii_case(own)))
        || holds_accounts(real)
        || ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"]
            .into_iter()
            .filter_map(std::env::var_os)
            .any(|own| real.as_os_str().eq_ignore_ascii_case(own))
}

/// Whether a folder directly in this one is a whole account.
#[cfg(unix)]
fn holds_accounts(dir: &Path) -> bool {
    ["/home", "/Users", "/var/home"].iter().any(|holds| dir == Path::new(holds))
}

/// `C:\Users`, wherever it was put: `PUBLIC` is the one account always in it.
#[cfg(windows)]
fn holds_accounts(dir: &Path) -> bool {
    ["PUBLIC", "USERPROFILE"]
        .into_iter()
        .filter_map(std::env::var_os)
        .any(|account| Path::new(&account).parent().is_some_and(|holds| dir.as_os_str().eq_ignore_ascii_case(holds)))
}

/// And the ones under which a folder is a whole disk — refused whether or not
/// anything is mounted there right now, because an unmounted mount point is
/// the same folder with the disk about to come back to it.
const HOLDS_A_DISK: [&str; 4] = ["/mnt", "/media", "/run/media", "/Volumes"];

/// What deleting `path` would actually remove, as a path: the directories
/// above it resolved, and the last component too unless it is a link, since one
/// folder has many names on Windows: `PROGRA~1`, or `Windows` and a dot.
///
/// The parents are resolved because a link on the way in must not be a way
/// round the filter — `<somewhere harmless>/link-to-root/etc` is `/etc` and is
/// answered for as `/etc`. The last component is not, because deleting a
/// symlink removes the link and never what it points at; refusing that because
/// of where it aims would make a stray link in the user's own folder
/// undeletable while protecting nothing.
///
/// The trash leaves a link alone too (`canonicalize_paths`), so the filter and
/// the operation are answering about the same file.
fn resolve(path: &Path) -> std::path::PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => {
            let lies = crate::disk::real(parent).unwrap_or_else(|_| parent.to_path_buf()).join(name);
            match lies.symlink_metadata() {
                Ok(there) if !there.is_symlink() => crate::disk::real(&lies).unwrap_or(lies),
                _ => lies,
            }
        }
        // No name to keep: the root itself, or a path ending in `..`.
        _ => crate::disk::real(path).unwrap_or_else(|_| path.to_path_buf()),
    }
}

/// Whether a path is the root of a mounted filesystem: it and its parent are
/// on different devices. Two `stat`s, no `/proc/mounts` to parse and no table
/// to keep in step with what is mounted now.
///
/// Unix only. On Windows the roots that matter — `C:\`, `D:\` — are already
/// the filesystem-root case above, and a volume mounted into a folder is a
/// reparse point that `std` gives no way to ask about.
/// Asked with `symlink_metadata`, so a symlink is answered for as the link it
/// is — it lives on the filesystem its parent does, and deleting it is
/// deleting the link, whatever disk it points into.
#[cfg(unix)]
pub fn is_mount_point(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Some(parent) = path.parent() else {
        return false;
    };
    let (Ok(here), Ok(above)) = (
        std::fs::symlink_metadata(path),
        std::fs::symlink_metadata(parent),
    ) else {
        return false;
    };
    here.dev() != above.dev()
}

#[cfg(not(unix))]
pub fn is_mount_point(_path: &Path) -> bool {
    false
}

/// Delete one file. The refusal comes back as an `io::Error` so that it lands
/// wherever the call site already reports why a deletion failed.
pub fn file(path: &Path) -> std::io::Result<()> {
    guard(path)?;
    std::fs::remove_file(path)
}

/// Delete a directory with nothing in it. One with something is left alone.
pub fn empty_dir(path: &Path) -> std::io::Result<()> {
    guard(path)?;
    match std::fs::remove_dir(path) {
        Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => Ok(()),
        removed => removed,
    }
}

/// Delete a directory and everything under it.
pub fn dir_all(path: &Path) -> std::io::Result<()> {
    guard(path)?;
    std::fs::remove_dir_all(path)
}

/// Delete whatever is there, without the caller having to know which it is.
///
/// The distinction is not "is it a directory" but "what is at this name":
/// `is_dir` follows symlinks, so a link to a folder answers yes and
/// `remove_dir_all` then refuses it — a symlinked folder in the tree could not
/// be deleted at all. Asked with `symlink_metadata`, a link is a link and is
/// unlinked, which is what deleting one means.
pub fn any(path: &Path) -> std::io::Result<()> {
    let link_or_dir = std::fs::symlink_metadata(path)?.file_type();
    // A link to a folder is itself a folder there, and so is a junction.
    #[cfg(windows)]
    if std::os::windows::fs::FileTypeExt::is_symlink_dir(&link_or_dir) {
        return empty_dir(path);
    }
    if link_or_dir.is_dir() {
        dir_all(path)
    } else {
        file(path)
    }
}

/// To the desktop's trash — the freedesktop.org spec on Linux and the BSDs,
/// `NSFileManager` on macOS, the recycle bin on Windows — so the file manager
/// can put it back. The error is a sentence, because the caller's next move is
/// to show it to the user and ask whether to delete for good instead.
///
/// It judges a path the way `resolve` does, which is what makes the filter and
/// the operation agree: `trash` canonicalises the *parent* and rejoins the file
/// name, so a symlink is trashed as the link and its target stays where it is.
pub fn to_trash(path: &Path) -> Result<(), String> {
    guard(path).map_err(|e| e.to_string())?;
    in_the_trash(path).map_err(|why| match why {
        // What the system said, without the crate's own dressing.
        trash::Error::Os { description, .. } | trash::Error::Unknown { description } => description,
        other => other.to_string(),
    })
}

/// Asking Finder, as the crate does if left to, needs the user's leave and a
/// Finder that is not busy.
#[cfg(target_os = "macos")]
fn in_the_trash(path: &Path) -> Result<(), trash::Error> {
    use trash::macos::{DeleteMethod, TrashContextExtMacos};
    let mut trash = trash::TrashContext::new();
    trash.set_delete_method(DeleteMethod::NsFileManager);
    trash.delete(path)
}

#[cfg(not(target_os = "macos"))]
fn in_the_trash(path: &Path) -> Result<(), trash::Error> {
    trash::delete(path)
}

fn guard(path: &Path) -> std::io::Result<()> {
    match too_dangerous_to_delete(path) {
        Some(why) => Err(std::io::Error::other(why)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The filter is about the shape of the path, so it can be asked about
    /// paths that do not exist — which is the point: the paths it exists to
    /// catch are the ones a bug built, and a bug can build `/` as easily as
    /// `/etc`. Nothing here deletes anything.
    #[test]
    fn a_path_too_dangerous_to_delete_is_refused_before_anything_happens() {
        #[cfg(unix)]
        for path in [
            "/",
            "/etc",
            "/usr",
            "/home",
            "/nonexistent-top-level",
            // Somebody's whole account, ours or not.
            "/home/somebody",
            "/home/somebody-else",
            "/Users/somebody",
            "/var/home/somebody",
            // And somebody's whole disk, mounted right now or not.
            "/mnt/disk",
            "/media/backup",
            "/run/media/somebody",
            "/Volumes/somebody",
        ] {
            assert!(
                too_dangerous_to_delete(Path::new(path)).is_some(),
                "{path} should be refused"
            );
        }
        // Anything below that depth is an ordinary file operation.
        for path in [
            "/home/somebody/notes.txt",
            "/mnt/disk/www/project",
            "/usr/share/doc",
            "notes.txt",
        ] {
            assert!(
                too_dangerous_to_delete(Path::new(path)).is_none(),
                "{path} should be allowed"
            );
        }
        // The home directory is the account; everything in it is deletable.
        if let Some(home) = std::env::home_dir()
            && home.exists()
        {
            assert!(too_dangerous_to_delete(&home).is_some());
            assert!(too_dangerous_to_delete(&home.join("some-file-of-theirs")).is_none());
        }
        // A mount point is a top-level directory wearing a longer name, and
        // `/proc` is one on every Linux there is.
        #[cfg(target_os = "linux")]
        if Path::new("/proc/self").exists() {
            assert!(is_mount_point(Path::new("/proc")));
            assert!(!is_mount_point(Path::new("/proc/self")));
        }
        // And the refusal reaches the operations themselves, not just the
        // question. Asked about a top-level name that does not exist: a test
        // must never point a deletion at a real system directory and trust the
        // filter to be the thing that saves it. The error says which refusal
        // it was, so this cannot pass on a plain "not found" either.
        #[cfg(unix)]
        let nothing = Path::new("/nonexistent-top-level");
        #[cfg(windows)]
        let nothing = &Path::new(&std::env::var_os("PUBLIC").unwrap()).with_file_name("nonexistent-account");
        for refusal in [
            dir_all(nothing).unwrap_err().to_string(),
            file(nothing).unwrap_err().to_string(),
            to_trash(nothing).unwrap_err(),
        ] {
            assert!(refusal.contains("refusing to delete"), "{refusal}");
        }
    }

    /// One folder has several names there. Only asked about.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_macs_folders_are_protected_by_each_of_their_names() {
        for path in [
            "/private/etc",
            "/private/var",
            "/etc",
            "/System/Volumes/Data",
            "/System/Volumes/Data/Users",
            "/System/Volumes/Data/Users/somebody",
            "/System/Volumes/Data/private/etc",
            "/System/Volumes/Data/Volumes/somebody",
            "/users/somebody",
        ] {
            assert!(too_dangerous_to_delete(Path::new(path)).is_some(), "{path} should be refused");
        }
        for path in ["/System/Volumes/Data/Users/somebody/notes.txt", "/private/tmp/notes.txt", "/Volumes/somebody/notes.txt"] {
            assert!(too_dangerous_to_delete(Path::new(path)).is_none(), "{path} should be allowed");
        }
        let home = crate::disk::real(&std::env::home_dir().unwrap()).unwrap();
        let other = Path::new("/System/Volumes/Data").join(home.strip_prefix("/").unwrap());
        assert!(other.exists() && too_dangerous_to_delete(&other).is_some());
        assert!(too_dangerous_to_delete(&home.with_file_name(home.file_name().unwrap().to_ascii_uppercase())).is_some());
    }

    /// A share has no recycle bin: said, and not destroyed as if it were one.
    #[cfg(windows)]
    #[test]
    fn what_no_recycle_bin_takes_is_left_where_it_is() {
        let dir = crate::testing::temp_path("no recycle bin");
        std::fs::create_dir_all(dir.join("full")).unwrap();
        std::fs::write(dir.join("a.txt"), "text").unwrap();
        std::fs::write(dir.join("full").join("b.txt"), "text").unwrap();
        let local = crate::disk::real(&dir).unwrap();
        let shared = Path::new(r"\\localhost").join(local.to_str().unwrap().replacen(':', "$", 1));
        // Every drive is shared so, to those who may manage the machine.
        if shared.exists() {
            for name in ["a.txt", "full"] {
                let why = to_trash(&shared.join(name)).unwrap_err();
                assert!(why.contains("Recycle Bin") && !why.contains("code:"), "{why}");
                assert!(dir.join(name).exists(), "{name} is gone");
            }
            assert!(dir.join("full").join("b.txt").exists());
        }
        dir_all(&dir).unwrap();
    }

    /// A drive's root is an ordinary place there, but for what Windows is.
    #[cfg(windows)]
    #[test]
    fn what_is_on_a_drive_can_be_deleted_and_not_what_windows_is() {
        let root = std::env::var("SystemRoot").unwrap();
        let drive = &root[..3];
        for path in [
            drive.to_string(),
            r"\\127.0.0.1\murci-no-share\".to_string(),
            root.to_uppercase(),
            std::env::var("ProgramFiles").unwrap().to_lowercase(),
            std::env::var("ProgramData").unwrap(),
            format!(r"{drive}Users"),
            format!(r"{drive}Users\Somebody"),
            format!("{drive}$RECYCLE.BIN"),
            // Other ways to say the same folders.
            format!("{root}."),
            format!("{root} "),
            format!(r"{root}\"),
            format!(r"{root}\System32\.."),
            root.replace('\\', "/"),
            format!(r"\\?\{root}"),
        ] {
            assert!(too_dangerous_to_delete(Path::new(&path)).is_some(), "{path} should be refused");
        }
        for path in [
            format!("{drive}notes.txt"),
            format!("{drive}project"),
            format!(r"{drive}Users\Somebody\notes.txt"),
            r"\\127.0.0.1\murci-no-share\notes.txt".to_string(),
        ] {
            assert!(too_dangerous_to_delete(Path::new(&path)).is_none(), "{path} should be allowed");
        }
    }

    /// The junction goes and what it leads to stays, there being no right to
    /// make a symlink needed to make one.
    #[cfg(windows)]
    #[test]
    fn a_junction_is_deleted_and_not_what_it_leads_to() {
        let root = crate::testing::temp_path("junction");
        std::fs::create_dir_all(root.join("real")).unwrap();
        std::fs::write(root.join("real/kept"), "").unwrap();
        let link = root.join("link");
        let made = crate::workers::program::quiet("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(root.join("real")).output().unwrap();
        assert!(made.status.success() && link.join("kept").exists());
        any(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(root.join("real/kept").exists());

        // One left leading nowhere, and one inside a folder deleted whole.
        for (at, target) in [("nowhere", "gone"), (r"real\out", "outside")] {
            std::fs::create_dir_all(root.join(target)).unwrap();
            std::fs::write(root.join(target).join("kept"), "").unwrap();
            let made = crate::workers::program::quiet("cmd").args(["/C", "mklink", "/J"]).arg(root.join(at)).arg(root.join(target)).output().unwrap();
            assert!(made.status.success());
        }
        dir_all(&root.join("gone")).unwrap();
        any(&root.join("nowhere")).unwrap();
        assert!(std::fs::symlink_metadata(root.join("nowhere")).is_err());
        any(&root.join("real")).unwrap();
        assert!(!root.join("real").exists() && root.join("outside/kept").exists());
    }

    /// The short name an old program sees, on a drive that keeps them.
    #[cfg(windows)]
    #[test]
    fn a_short_name_is_the_folder_it_stands_for() {
        let programs = std::env::var("ProgramFiles").unwrap();
        let short = Path::new(&programs).with_file_name("PROGRA~1");
        if crate::disk::real(&short).is_ok_and(|real| real.as_os_str().eq_ignore_ascii_case(&programs)) {
            assert!(too_dangerous_to_delete(&short).is_some());
        }
    }

    /// The same place said another way, and what is not there at all.
    #[test]
    fn a_path_is_judged_by_where_it_ends_however_it_is_said() {
        if let Some(home) = std::env::home_dir().filter(|home| home.is_dir()) {
            let name = home.file_name().unwrap();
            for said in [home.join("."), home.join("..").join(name), home.join("")] {
                assert!(too_dangerous_to_delete(&said).is_some(), "{}", said.display());
            }
        }
        let root = crate::testing::temp_path("judged");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("kept"), "").unwrap();
        assert_eq!(any(&root.join("none")).unwrap_err().kind(), std::io::ErrorKind::NotFound);
        // One with something in it is left as it is by what only takes an empty one.
        std::fs::write(root.join("a/in"), "").unwrap();
        empty_dir(&root.join("a")).unwrap();
        assert!(root.join("a/in").exists());
        any(&root.join("a").join("..").join("a")).unwrap();
        assert!(!root.join("a").exists() && root.join("kept").exists());
    }

    /// Deleting a symlink deletes the link. So a link is judged where it lies
    /// — a link aimed somewhere the filter would never delete is still the
    /// user's link to delete — while a *directory* symlinked on the way to the
    /// path is resolved, or the filter could be walked round by pointing at it
    /// from somewhere harmless.
    ///
    /// The dangerous end of every case here is a name that does not exist:
    /// what is asserted is where the filter draws the line, and there is no
    /// version of this test worth running that has a real system directory at
    /// the other end of the link.
    #[test]
    #[cfg(unix)]
    fn a_symlink_is_judged_where_it_lies_and_never_by_what_it_points_at() {
        let root = crate::testing::temp_root().join(format!("te-link-{}", std::process::id()));
        let _ = dir_all(&root);
        std::fs::create_dir_all(root.join("real")).unwrap();

        // A link at a top-level name, sitting somewhere ordinary: deleting it
        // unlinks it and what it names is none the wiser, so it is allowed.
        let to_root = root.join("points-at-root");
        std::os::unix::fs::symlink("/nonexistent-top-level", &to_root).unwrap();
        assert!(too_dangerous_to_delete(&to_root).is_none());
        file(&to_root).unwrap();
        assert!(!to_root.is_symlink());

        // A link to a folder is a link: `any` unlinks it rather than handing
        // it to `remove_dir_all`, which refuses a symlink and would leave a
        // folder in the tree that cannot be deleted at all. What it pointed at
        // stays.
        let to_folder = root.join("points-at-real");
        std::os::unix::fs::symlink(root.join("real"), &to_folder).unwrap();
        any(&to_folder).unwrap();
        assert!(!to_folder.is_symlink());
        assert!(root.join("real").is_dir());

        // The other direction: the last component is an ordinary name reached
        // through a link. Resolving the parents is what catches it — asked
        // only, and about a name nothing has, because the answer is about the
        // depth the path lands at and needs no directory to be there.
        let sideways = root.join("sideways");
        std::os::unix::fs::symlink("/", &sideways).unwrap();
        assert!(
            too_dangerous_to_delete(&sideways.join("nonexistent-top-level")).is_some(),
            "a path through a link is judged where it lands"
        );

        let _ = dir_all(&root);
    }

    /// A real tree in the temp directory, deep enough that nothing in it is
    /// near the depths the filter refuses: `<tmp>/te-<tag>-<pid>/one/two/
    /// three/four/kept.txt`. The tests below build links into it and check
    /// what is still on disk afterwards, rather than what the filter says.
    #[cfg(unix)]
    fn a_deep_tree(tag: &str) -> std::path::PathBuf {
        let root = crate::testing::temp_root().join(format!("te-{tag}-{}", std::process::id()));
        let _ = dir_all(&root);
        std::fs::create_dir_all(root.join("one/two/three/four")).unwrap();
        std::fs::write(root.join("one/two/three/four/kept.txt"), "kept\n").unwrap();
        root
    }

    /// Deleting a link deletes the link. Not the folder it points at, not the
    /// file it points at, and not one that points nowhere at all.
    #[test]
    #[cfg(unix)]
    fn a_link_deep_in_a_tree_goes_and_what_it_points_at_stays() {
        let root = a_deep_tree("link-lives");
        let four = root.join("one/two/three/four");
        let kept = four.join("kept.txt");

        let to_folder = root.join("one/two/door-to-four");
        std::os::unix::fs::symlink(&four, &to_folder).unwrap();
        any(&to_folder).unwrap();
        assert!(!to_folder.is_symlink(), "the link is gone");
        assert!(four.is_dir(), "the folder it pointed at is not");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "kept\n");

        let to_file = root.join("one/two/door-to-kept");
        std::os::unix::fs::symlink(&kept, &to_file).unwrap();
        any(&to_file).unwrap();
        assert!(!to_file.is_symlink());
        assert!(kept.is_file(), "the file it pointed at is not");

        // A link to nothing is still a link, and deleting it must work — it is
        // the one thing in a tree that `metadata` cannot answer about at all.
        let broken = root.join("one/two/door-to-nowhere");
        std::os::unix::fs::symlink(root.join("one/two/never-existed"), &broken).unwrap();
        any(&broken).unwrap();
        assert!(!broken.is_symlink());

        let _ = dir_all(&root);
    }

    /// The other half: resolving the parents must not turn an ordinary
    /// deletion into a refusal or into deleting the wrong thing. A file
    /// reached through a link is deleted where it really lives, and the link
    /// it was reached through is left alone.
    #[test]
    #[cfg(unix)]
    fn deleting_through_a_link_deletes_what_is_really_there() {
        let root = a_deep_tree("link-through");
        let door = root.join("door");
        std::os::unix::fs::symlink(root.join("one/two/three"), &door).unwrap();

        any(&door.join("four/kept.txt")).unwrap();
        assert!(!root.join("one/two/three/four/kept.txt").exists());
        assert!(door.is_symlink(), "the way in is not the thing deleted");

        any(&door.join("four")).unwrap();
        assert!(!root.join("one/two/three/four").exists());
        assert!(root.join("one/two/three").is_dir());

        let _ = dir_all(&root);
    }

    /// A folder deleted wholesale takes the links inside it and nothing they
    /// point at — `remove_dir_all` does not follow them, and a filter that
    /// resolved its way into another disk would be the worst bug in this file.
    #[test]
    #[cfg(unix)]
    fn a_tree_deleted_wholesale_does_not_follow_the_links_inside_it() {
        let root = a_deep_tree("link-inside");
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("safe.txt"), "safe\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("one/two/three/way-out")).unwrap();
        std::os::unix::fs::symlink(outside.join("safe.txt"), root.join("one/two/file-out"))
            .unwrap();

        dir_all(&root.join("one")).unwrap();
        assert!(!root.join("one").exists());
        assert!(outside.is_dir(), "what the links pointed at is untouched");
        assert_eq!(
            std::fs::read_to_string(outside.join("safe.txt")).unwrap(),
            "safe\n"
        );

        let _ = dir_all(&root);
    }

    /// What makes the filter a filter: there is no way round it in the source.
    /// A deletion written anywhere else — in a worker, in a test tidying up
    /// after itself — fails here by name, with the line to fix.
    #[test]
    fn nothing_outside_this_file_deletes_anything() {
        let mut stack = vec![std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut strays = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read src").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|e| e != "rs")
                    || path.file_name().is_some_and(|n| n == "delete.rs")
                {
                    continue;
                }
                let text = std::fs::read_to_string(&path).expect("read source");
                for (number, line) in text.lines().enumerate() {
                    // The call, `fs::remove_dir_all(x)`, and the import that
                    // would let it be written without one — including
                    // `use std::fs::{remove_file, …}` and a rename. `trash::`
                    // at all, rather than `trash::delete`: the crate also
                    // offers `delete_all` and an `os_limited` that empties the
                    // trash, and none of them belong anywhere but here.
                    let paths_of_shame = ["fs::remove_file", "fs::remove_dir", "fs::{remove"];
                    if paths_of_shame.iter().any(|bad| line.contains(bad))
                        || line.contains("trash::")
                    {
                        strays.push(format!("{}:{}", path.display(), number + 1));
                    }
                }
            }
        }
        assert!(
            strays.is_empty(),
            "these delete without the filter — call `workers::delete::{{file, dir_all, \
             to_trash}}` instead:\n{}",
            strays.join("\n")
        );
    }
}
