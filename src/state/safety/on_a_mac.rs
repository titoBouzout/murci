//! What a Mac's disks do that others' do not: names that are one whatever their
//! capitals and however their accents are written, disks of other kinds, and a
//! Trash on each.

use super::*;

/// Every way of writing this name that a disk may take for the same.
const SPELLINGS: [&str; 3] = ["\u{dc}n\u{ef} a.txt", "U\u{308}ni\u{308} a.txt", "\u{dc}N\u{cf} A.TXT"];

/// A disk in a file, mounted where Finder does not show it.
struct Disk {
    image: PathBuf,
    at: PathBuf,
}

fn hdiutil(args: &[&std::ffi::OsStr]) {
    let out = crate::workers::program::quiet("hdiutil").args(args).output().unwrap();
    assert!(out.status.success(), "hdiutil {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

impl Disk {
    fn new(kind: &str) -> Disk {
        let image = temp_path("disk").with_extension("dmg");
        hdiutil(&["create".as_ref(), "-size".as_ref(), "60m".as_ref(), "-fs".as_ref(), kind.as_ref(), "-volname".as_ref(), "murci".as_ref(), image.as_ref()]);
        let at = temp_path("mounted");
        std::fs::create_dir(&at).unwrap();
        let disk = Disk { image, at };
        disk.attach(&[]);
        disk
    }

    fn attach(&self, how: &[&str]) {
        let args = ["attach".as_ref(), self.image.as_os_str(), "-nobrowse".as_ref(), "-mountpoint".as_ref(), self.at.as_ref()];
        hdiutil(&args.into_iter().chain(how.iter().map(|word| word.as_ref())).collect::<Vec<_>>());
    }

    /// As pulling it out does, whoever is using it.
    fn detach(&self) {
        hdiutil(&["detach".as_ref(), self.at.as_ref(), "-force".as_ref()]);
    }

    /// What is on it, but for what the system keeps there for itself.
    fn holds(&self) -> Vec<String> {
        let names = std::fs::read_dir(&self.at).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<String> = names.filter(|name| !name.starts_with('.') || name.starts_with(".murci")).collect();
        names.sort();
        names
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = crate::workers::program::quiet("hdiutil").args(["detach", "-force"]).arg(&self.at).output();
    }
}

/// A file asked for by two names is one buffer where the disk says it is one
/// file, and two where it says there are two.
#[track_caller]
fn one_buffer_a_file(folder: &Path) {
    let folder = &crate::disk::real(folder).unwrap();
    for other in &SPELLINGS[1..] {
        let (first, second) = (folder.join(SPELLINGS[0]), folder.join(other));
        std::fs::write(&first, "text\n").unwrap();
        let is_one = second.exists();
        if !is_one {
            std::fs::write(&second, "another\n").unwrap();
        }
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        for path in [&first, &second] {
            state.apply(Action::OpenPath(path.clone()), &w);
            until(&mut state, &w, &rx, "the file", |state| state.opening.is_empty());
        }
        settle(&mut state, &w, &rx);
        assert_eq!(state.docs.len(), if is_one { 1 } else { 2 }, "{} in {}", other.escape_unicode(), folder.display());
        // By the name the sidebar lists it under, or neither knows the other.
        let listed: Vec<PathBuf> = crate::disk::listed(folder).unwrap().map(|(name, _)| folder.join(name)).collect();
        for doc in state.docs.values() {
            let path = doc.path.as_ref().unwrap();
            assert!(listed.iter().any(|name| name.as_os_str() == path.as_os_str()), "{path:?} is not in {listed:?}");
        }
        for path in listed.iter().filter(|path| path.extension().is_some_and(|ending| ending.eq_ignore_ascii_case("txt"))) {
            crate::workers::delete::file(path).unwrap();
        }
    }
}

#[test]
fn a_file_is_one_whatever_its_capitals_and_accents() {
    let folder = temp_path("spelled");
    std::fs::create_dir(&folder).unwrap();
    one_buffer_a_file(&folder);
}

/// `/tmp` and `/etc` are links, and either name of what is in them is asked for.
#[test]
fn a_file_in_a_linked_folder_of_the_system_is_one() {
    let name = format!("murci-linked-{}.txt", std::process::id());
    let (linked, real) = (Path::new("/tmp").join(&name), Path::new("/private/tmp").join(&name));
    std::fs::write(&linked, "text\n").unwrap();
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    for path in [&linked, &real] {
        state.apply(Action::OpenPath(path.clone()), &w);
        until(&mut state, &w, &rx, "the file", |state| state.opening.is_empty());
    }
    assert_eq!(state.docs.len(), 1);
    assert_eq!(state.docs.values().next().unwrap().path.as_ref(), Some(&real));
    crate::workers::delete::file(&real).unwrap();
}

/// Only the capitals, or only how the accents are written, by us and by another
/// program: the tab has the new name, and a save goes to it.
#[test]
fn a_file_renamed_to_another_spelling_is_followed() {
    for to in &SPELLINGS[1..] {
        for is_ours in [true, false] {
            let folder = temp_path("respelled");
            std::fs::create_dir(&folder).unwrap();
            let (from, to) = (folder.join(SPELLINGS[0]), folder.join(to));
            std::fs::write(&from, "text\n").unwrap();
            let (w, rx) = Workers::new();
            let mut state = AppState::default();
            state.apply(Action::ShowTreeRoot { path: folder.clone(), window: None, reveal: None }, &w);
            let tab = open_in(&mut state, &w, &rx, &from);
            match is_ours {
                true => w.fs.rename(from.clone(), to.clone()),
                false => std::fs::rename(&from, &to).unwrap(),
            }
            let is_named = |state: &AppState| state.docs.values().all(|doc| doc.path.as_ref().is_some_and(|path| path.as_os_str() == to.as_os_str()));
            until(&mut state, &w, &rx, &format!("{} by us: {is_ours}", to.display().to_string().escape_unicode()), is_named);
            type_in(&mut state, &w, tab, "mine ");
            assert_eq!(saved(&mut state, &w, &rx, &to), b"mine text\n");
            settle(&mut state, &w, &rx);
            assert!(is_named(&state) && state.docs.len() == 1);
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        }
    }
}

/// The kinds of disk there are to plug in, and one that tells capitals apart.
const KINDS: [&str; 5] = ["Case-sensitive APFS", "HFS+", "Case-sensitive HFS+", "ExFAT", "MS-DOS"];

#[test]
#[ignore = "mounts disks; run with `make mac`"]
fn a_file_is_one_on_every_kind_of_disk() {
    for kind in KINDS {
        println!("{kind}");
        one_buffer_a_file(&Disk::new(kind).at);
    }
}

/// A disk may write a name one way, and the system tell of it in another.
#[test]
#[ignore = "mounts disks; run with `make mac`"]
fn what_others_do_is_seen_on_every_kind_of_disk() {
    for kind in KINDS {
        println!("{kind}");
        let disk = Disk::new(kind);
        let folder = crate::disk::real(&disk.at).unwrap();
        let inside = folder.join("\u{dc}n\u{ef}");
        std::fs::create_dir(&inside).unwrap();
        std::fs::write(inside.join("\u{e9}.txt"), "text\n").unwrap();
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::ShowTreeRoot { path: folder.clone(), window: None, reveal: None }, &w);
        open_in(&mut state, &w, &rx, &crate::disk::real(&inside.join("\u{e9}.txt")).unwrap());
        let rows = |state: &AppState| state.win().tree.rows(&state.tree_cache).iter().map(|row| row.entry.path.clone()).filter(|path| *path != folder).collect::<Vec<_>>();
        let listed = |state: &AppState| rows(state).into_iter().find(|path| path.is_dir());
        until(&mut state, &w, &rx, "the folder", |state| listed(state).is_some());
        let shown = listed(&state).unwrap();
        if !state.win().tree.is_expanded(&folder, &shown) {
            state.apply(Action::ToggleDir { root: None, path: shown }, &w);
        }
        until(&mut state, &w, &rx, "what is in it", |state| rows(state).len() == 2);
        settle(&mut state, &w, &rx);
        std::fs::write(inside.join("\u{f1}.txt"), "").unwrap();
        until(&mut state, &w, &rx, "the new file", |state| rows(state).len() == 3);
        std::fs::write(inside.join("\u{e9}.txt"), "of another\n").unwrap();
        until(&mut state, &w, &rx, "the new text", |state| state.docs.values().all(|doc| doc.text == "of another\n"));
        crate::workers::delete::file(&inside.join("\u{f1}.txt")).unwrap();
        until(&mut state, &w, &rx, "the file to go", |state| rows(state).len() == 2);
        assert!(rows(&state).iter().any(|row| state.docs.values().any(|doc| doc.path.as_deref() == Some(row))), "the open file's row is not its own");
    }
}

/// Whole or not at all, on disks with no owners, no links and no attributes too.
#[test]
#[ignore = "mounts disks; run with `make mac`"]
fn a_save_is_whole_on_every_kind_of_disk() {
    for kind in KINDS {
        println!("{kind}");
        let disk = Disk::new(kind);
        let path = disk.at.join("a.txt");
        for text in ["one", "two"] {
            crate::disk::write(&path, text.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        let tagged = crate::workers::program::quiet("xattr").args(["-w", "org.murci.test", "kept"]).arg(&path).status().unwrap();
        assert!(tagged.success());
        crate::disk::write(&path, b"three").unwrap();
        let kept = crate::workers::program::quiet("xattr").args(["-p", "org.murci.test"]).arg(&path).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&kept.stdout).trim(), "kept");
        assert_eq!(disk.holds(), ["a.txt"]);

        // Full: what was there stays, and nothing is left beside it.
        let filler = disk.at.join("filler");
        let mut file = std::fs::File::create(&filler).unwrap();
        for size in [1 << 20, 1 << 12, 1] {
            while std::io::Write::write_all(&mut file, &vec![b'x'; size]).is_ok() {}
        }
        drop(file);
        let long = vec![b'y'; 4 << 20];
        let refused = crate::disk::write(&path, &long).unwrap_err();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "three", "{refused}");
        assert_eq!(disk.holds(), ["a.txt", "filler"]);
        crate::workers::delete::file(&filler).unwrap();

        disk.detach();
        disk.attach(&["-readonly"]);
        assert!(crate::disk::write(&path, b"four").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "three");
        assert!(crate::workers::delete::to_trash(&path).is_err());
        assert!(path.exists());
    }
}

/// Things to delete, with a name nothing else in a Trash has.
fn some_things(folder: &Path) -> Vec<PathBuf> {
    let name = |what: &str| folder.join(format!("murci {} {what}", std::process::id()));
    let things = [name("file"), name("a \"quoted\" 'n\u{e4}me' \\ $HOME"), name("folder"), name("link")];
    std::fs::write(&things[0], "text").unwrap();
    std::fs::write(&things[1], "text").unwrap();
    std::fs::create_dir(&things[2]).unwrap();
    std::fs::write(things[2].join("in it"), "text").unwrap();
    // Leading nowhere, so that nothing else can be deleted by it.
    std::os::unix::fs::symlink("/nonexistent-top-level", &things[3]).unwrap();
    things.to_vec()
}

fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

/// Whatever the disk, a thing deleted is in a Trash or where it was. It is taken
/// out of the user's own again.
#[test]
#[ignore = "uses the Trash; run with `make mac`"]
fn what_is_deleted_is_in_the_trash_or_where_it_was() {
    let home = std::env::home_dir().unwrap().join(".Trash");
    let gone = |things: &[PathBuf], trash: &Path| {
        for thing in things {
            crate::workers::delete::to_trash(thing).unwrap();
            assert!(!is_there(thing), "{}", thing.display());
            let kept = trash.join(thing.file_name().unwrap());
            assert!(is_there(&kept), "{} is not in {}", thing.display(), trash.display());
            // Where Finder's Put Back has its answer from, for whoever reads this.
            let store = std::fs::read(trash.join(".DS_Store")).unwrap_or_default();
            println!("could be put back: {}", memchr::memmem::find(&store, b"ptbL").is_some());
            crate::workers::delete::any(&kept).unwrap();
        }
    };
    let folder = temp_path("trashed");
    std::fs::create_dir(&folder).unwrap();
    gone(&some_things(&folder), &home);

    let user = rustix::process::getuid().as_raw().to_string();
    for kind in ["Case-sensitive APFS", "HFS+", "ExFAT", "MS-DOS"] {
        println!("{kind}");
        let disk = Disk::new(kind);
        let file = disk.at.join(format!("murci {} on a disk.txt", std::process::id()));
        std::fs::write(&file, "text").unwrap();
        match crate::workers::delete::to_trash(&file) {
            Ok(()) => {
                let kept = [disk.at.join(".Trashes").join(&user), home.clone()].map(|trash| trash.join(file.file_name().unwrap()));
                println!("in {:?}", kept.iter().find(|kept| is_there(kept)));
                assert!(kept.iter().any(|kept| is_there(kept)) && !file.exists(), "it was destroyed");
            }
            Err(why) => {
                println!("refused: {why}");
                assert!(file.exists(), "refused, and gone: {why}");
            }
        }
    }
}

/// Pulled out with a file of it open and unsaved, and put back.
#[test]
#[ignore = "mounts disks; run with `make mac`"]
fn a_disk_taken_out_takes_no_text_with_it() {
    let disk = Disk::new("HFS+");
    let folder = crate::disk::real(&disk.at).unwrap();
    let (path, other) = (folder.join("a.txt"), folder.join("b.txt"));
    std::fs::write(&path, "text\n").unwrap();
    std::fs::write(&other, "other\n").unwrap();
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    state.apply(Action::ShowTreeRoot { path: folder.clone(), window: None, reveal: None }, &w);
    open_in(&mut state, &w, &rx, &other);
    let tab = open_in(&mut state, &w, &rx, &path);
    type_in(&mut state, &w, tab, "mine ");
    let text = |state: &AppState| state.doc_of(tab).map(|doc| doc.text.to_string());

    disk.detach();
    settle(&mut state, &w, &rx);
    assert_eq!(text(&state).as_deref(), Some("mine text\n"));
    assert!(state.doc_of(tab).unwrap().is_dirty());
    assert!(state.folders().contains(&folder), "its folder is not forgotten");

    disk.attach(&[]);
    until(&mut state, &w, &rx, "the folder", |state| state.tree_cache.has_listing(&folder));
    settle(&mut state, &w, &rx);
    assert_eq!(text(&state).as_deref(), Some("mine text\n"));
    assert_eq!(saved(&mut state, &w, &rx, &path), b"mine text\n");
    std::fs::write(folder.join("c.txt"), "").unwrap();
    until(&mut state, &w, &rx, "the new file", |state| {
        state.win().tree.rows(&state.tree_cache).iter().any(|row| row.entry.path.ends_with("c.txt"))
    });
}

/// A move from one disk to another is a copy and a deletion. What cannot be
/// copied keeps all of it where it was.
#[test]
#[ignore = "mounts disks; run with `make mac`"]
fn a_folder_moves_to_another_disk_whole_or_not_at_all() {
    let disk = Disk::new("HFS+");
    let from = temp_path("crossing");
    std::fs::create_dir_all(from.join("deep")).unwrap();
    std::fs::write(from.join("deep/a.txt"), "text").unwrap();
    std::os::unix::fs::symlink("deep/a.txt", from.join("link")).unwrap();
    std::os::unix::fs::symlink("nowhere", from.join("broken")).unwrap();
    let (w, rx) = Workers::new();
    let answer = || loop {
        match rx.recv_timeout(Duration::from_secs(20)).expect("an answer") {
            Action::Status(said) => return Ok(said),
            Action::Error(said) => return Err(said),
            _ => {}
        }
    };
    let to = disk.at.join("arrived");
    w.fs.rename(from.clone(), to.clone());
    answer().unwrap();
    assert!(!from.exists());
    assert_eq!(std::fs::read_to_string(to.join("link")).unwrap(), "text");
    assert_eq!(std::fs::read_link(to.join("broken")).unwrap(), Path::new("nowhere"));

    let piped = temp_path("piped");
    std::fs::create_dir(&piped).unwrap();
    std::fs::write(piped.join("a.txt"), "text").unwrap();
    assert!(crate::workers::program::quiet("mkfifo").arg(piped.join("pipe")).status().unwrap().success());
    w.fs.rename(piped.clone(), disk.at.join("piped"));
    answer().unwrap_err();
    assert_eq!(std::fs::read_to_string(piped.join("a.txt")).unwrap(), "text");
    assert!(is_there(&piped.join("pipe")));
}
