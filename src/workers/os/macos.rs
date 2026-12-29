//! Files on the clipboard of a Mac: an item for each, with its address, as
//! Finder writes them and reads them. And the menu its file dialogs need.

use std::io;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem, NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};

/// Finder has no cut, only a paste that moves, so this is a word of ours: here
/// and in another Murci it is a cut, and a copy to everybody else.
const CUT: &str = "org.murci.cut";

pub fn put_files(cut: bool, paths: &[PathBuf], plain: &str) -> io::Result<()> {
    put_files_on(&NSPasteboard::generalPasteboard(), cut, paths, plain)
}

pub fn files() -> Option<(bool, Vec<PathBuf>)> {
    files_on(&NSPasteboard::generalPasteboard())
}

pub fn text() -> Option<String> {
    text_on(&NSPasteboard::generalPasteboard())
}

/// Take a cut off once any of it was pasted; anything put there since stays.
pub fn spend(pasted: &[PathBuf]) {
    spend_on(&NSPasteboard::generalPasteboard(), pasted);
}

/// What `open` does with these arguments. It ends once the application has
/// been told, and says so when none could be.
pub fn open<'a>(args: impl IntoIterator<Item = &'a std::ffi::OsStr>) -> io::Result<()> {
    let mut command = crate::workers::program::quiet("/usr/bin/open");
    let said = super::detached(command.args(args)).stderr(std::process::Stdio::piped()).output()?;
    match said.status.success() {
        true => Ok(()),
        false => Err(io::Error::other(String::from_utf8_lossy(&said.stderr).trim().to_string())),
    }
}

/// Select them all in Finder, where `open -R` leaves only the last selected.
/// Finder says nothing of one that is gone, so that is asked here.
pub fn reveal(paths: &[PathBuf]) -> io::Result<()> {
    let mut urls = Vec::new();
    for path in paths {
        path.symlink_metadata().map_err(|why| io::Error::new(why.kind(), format!("{}: {why}", path.display())))?;
        urls.push(NSURL::from_file_path(path).ok_or_else(|| io::Error::other(format!("{} has no address", path.display())))?);
    }
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
    Ok(())
}

fn put_files_on(board: &NSPasteboard, cut: bool, paths: &[PathBuf], plain: &str) -> io::Result<()> {
    let refused = || io::Error::other("the clipboard refused it");
    let mut items: Vec<Retained<ProtocolObject<dyn objc2_app_kit::NSPasteboardWriting>>> = Vec::new();
    for path in paths {
        let item = NSPasteboardItem::new();
        let mut is_put = item.setString_forType(&NSString::from_str(&crate::state::paths::file_url(path)), file_url());
        // Once for them all: whoever wants text may join what every item says.
        if items.is_empty() {
            is_put &= item.setString_forType(&NSString::from_str(plain), plain_text());
            if cut {
                is_put &= item.setString_forType(&NSString::from_str("1"), &NSString::from_str(CUT));
            }
        }
        if !is_put {
            return Err(refused());
        }
        items.push(ProtocolObject::from_retained(item));
    }
    board.clearContents();
    match board.writeObjects(&NSArray::from_retained_slice(&items)) {
        true => Ok(()),
        false => Err(refused()),
    }
}

fn files_on(board: &NSPasteboard) -> Option<(bool, Vec<PathBuf>)> {
    let items = board.pasteboardItems()?;
    let paths: Vec<PathBuf> = items
        .iter()
        .filter_map(|item| NSURL::URLWithString(&*item.stringForType(file_url())?))
        .filter(|url| url.isFileURL())
        // Finder may name a file by its number: this asks the disk for its path.
        .filter_map(|url| url.filePathURL()?.path())
        .map(|path| crate::disk::own_name(std::path::Path::new(&path.to_string())))
        .collect();
    let cut = items.iter().any(|item| item.stringForType(&NSString::from_str(CUT)).is_some());
    (!paths.is_empty()).then_some((cut, paths))
}

fn text_on(board: &NSPasteboard) -> Option<String> {
    board.stringForType(plain_text()).map(|text| text.to_string())
}

fn spend_on(board: &NSPasteboard, pasted: &[PathBuf]) {
    if files_on(board).is_some_and(|(cut, ours)| cut && ours.iter().any(|path| pasted.contains(path))) {
        board.clearContents();
    }
}

fn file_url() -> &'static NSString {
    // SAFETY: a constant of AppKit, which is linked and never changes it.
    unsafe { NSPasteboardTypeFileURL }
}

fn plain_text() -> &'static NSString {
    // SAFETY: as above.
    unsafe { NSPasteboardTypeString }
}

/// What the Edit menu has for a dialog: what each entry is called, does, and is struck with beside ⌘.
/// A capital is with Shift.
fn edits() -> [(&'static str, Sel, &'static str); 6] {
    [
        ("Undo", sel!(undo:), "z"),
        ("Redo", sel!(redo:), "Z"),
        ("Cut", sel!(cut:), "x"),
        ("Copy", sel!(copy:), "c"),
        ("Paste", sel!(paste:), "v"),
        ("Select All", sel!(selectAll:), "a"),
    ]
}

/// Show a dialog, on a thread that may wait. A Mac's text fields take ⌘C and
/// the like from the Edit menu, where they are only meanwhile: the editor has
/// these keys itself, and a menu would have them first.
pub fn show(dialog: impl FnOnce()) {
    struct Taken;
    impl Drop for Taken {
        fn drop(&mut self) {
            dispatch2::run_on_main(take_edits);
        }
    }
    dispatch2::run_on_main(put_edits);
    let _taken = Taken;
    dialog();
}

/// The list of emoji and signs, beside the caret. What is picked is typed.
pub fn show_emoji() {
    if let Some(main) = MainThreadMarker::new() {
        NSApplication::sharedApplication(main).orderFrontCharacterPalette(None);
    }
}

/// An entry of a menu, struck with `key` and what is held beside it.
fn entry(main: MainThreadMarker, name: &str, action: Sel, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: selectors every responder may be sent, each with its sender.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(main), &NSString::from_str(name), Some(action), &NSString::from_str(key))
    }
}

const EDIT: &str = "Edit";

/// The Edit menu, with the one entry the system strikes by itself: Globe+E.
/// ⌃⌘Space is in the keymap.
pub fn have_edit_menu() {
    let Some(main) = MainThreadMarker::new() else { return };
    let Some(bar) = NSApplication::sharedApplication(main).mainMenu() else { return };
    let title = NSString::from_str(EDIT);
    if bar.itemWithTitle(&title).is_some() {
        return;
    }
    let menu = NSMenu::initWithTitle(NSMenu::alloc(main), &title);
    let emoji = entry(main, "Emoji & Symbols", sel!(orderFrontCharacterPalette:), "e");
    emoji.setKeyEquivalentModifierMask(NSEventModifierFlags::Function);
    menu.addItem(&emoji);
    let held = NSMenuItem::new(main);
    held.setTitle(&title);
    held.setSubmenu(Some(&menu));
    bar.addItem(&held);
}

fn edit_menu(main: MainThreadMarker) -> Option<Retained<NSMenu>> {
    NSApplication::sharedApplication(main).mainMenu()?.itemWithTitle(&NSString::from_str(EDIT))?.submenu()
}

fn put_edits(main: MainThreadMarker) {
    let Some(menu) = edit_menu(main) else { return };
    for (at, (name, action, key)) in edits().into_iter().enumerate() {
        menu.insertItem_atIndex(&entry(main, name, action, key), at as isize);
    }
}

fn take_edits(main: MainThreadMarker) {
    let Some(menu) = edit_menu(main) else { return };
    for (name, ..) in edits() {
        if let Some(item) = menu.itemWithTitle(&NSString::from_str(name)) {
            menu.removeItem(&item);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a text field is edited by has a method for each; the undoing is
    /// its window's.
    #[test]
    fn a_text_field_knows_what_the_menu_sends() {
        use objc2::ClassType as _;
        for (name, action, _) in edits().into_iter().skip(2) {
            assert!(objc2_app_kit::NSTextView::class().instance_method(action).is_some(), "{name}");
        }
    }

    /// Files with names that take some care, on the disk.
    fn some_files() -> Vec<PathBuf> {
        let folder = crate::testing::temp_path("pasteboard");
        std::fs::create_dir_all(folder.join("a folder")).unwrap();
        // A Mac's temporary folder is behind a link.
        let folder = crate::disk::real(&folder).unwrap();
        let names = ["plain.txt", "100% #1?.txt", "ünï 文.txt", "a \"quoted\" 'name'", "with: colon", "two\nlines"];
        let mut paths: Vec<PathBuf> = names.iter().map(|name| folder.join(name)).collect();
        for path in &paths {
            std::fs::write(path, "").unwrap();
        }
        paths.push(folder.join("a folder"));
        paths
    }

    /// Said and not left to somebody waiting for a window.
    #[test]
    fn what_nothing_opens_is_said() {
        let folder = crate::testing::temp_path("open");
        std::fs::create_dir_all(&folder).unwrap();
        let unknown = folder.join("a.murci-no-such-kind");
        std::fs::write(&unknown, [0u8, 159, 146, 150]).unwrap();
        for args in [vec![unknown.as_os_str()], vec![folder.join("gone.txt").as_os_str()], vec!["-a".as_ref(), "no such application".as_ref(), folder.as_os_str()]] {
            let why = open(args.iter().copied()).unwrap_err().to_string();
            assert!(!why.is_empty() && !why.contains("Usage"), "{why}");
        }
        assert!(reveal(&[unknown, folder.join("gone.txt")]).unwrap_err().to_string().contains("gone.txt"));
    }

    /// On a clipboard of this test's own; the user's is not touched.
    #[test]
    fn files_go_there_and_back() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let paths = some_files();
        assert_eq!((files_on(&board), text_on(&board)), (None, None));
        for cut in [true, false] {
            put_files_on(&board, cut, &paths, "plain\nnames").unwrap();
            assert_eq!(files_on(&board), Some((cut, paths.clone())));
            assert_eq!(text_on(&board).as_deref(), Some("plain\nnames"));
        }
    }

    #[test]
    fn a_cut_is_spent_by_pasting_it() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let paths = some_files();
        put_files_on(&board, true, &paths, "").unwrap();
        spend_on(&board, &[PathBuf::from("/another")]);
        assert!(files_on(&board).is_some(), "another's are left");
        spend_on(&board, &paths[..1]);
        assert_eq!(files_on(&board), None);
        put_files_on(&board, false, &paths, "").unwrap();
        spend_on(&board, &paths);
        assert!(files_on(&board).is_some(), "a copy can be pasted again");
    }

    /// As Finder and others write it: no word on cutting, a file named by its
    /// number, and addresses that are no file.
    #[test]
    fn what_others_put_there_is_read() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let paths = some_files();
        let put = |address: &str| {
            let item = NSPasteboardItem::new();
            assert!(item.setString_forType(&NSString::from_str(address), file_url()));
            board.clearContents();
            assert!(board.writeObjects(&NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)])));
        };
        let url = NSURL::URLWithString(&NSString::from_str(&crate::state::paths::file_url(&paths[1]))).unwrap();
        let numbered = url.fileReferenceURL().and_then(|url| url.absoluteString()).unwrap().to_string();
        assert!(numbered.contains("/.file/id="), "{numbered}");
        put(&numbered);
        assert_eq!(files_on(&board), Some((false, vec![paths[1].clone()])));
        put("https://example.com/a.txt");
        assert_eq!(files_on(&board), None);

        board.clearContents();
        assert!(board.setString_forType(&NSString::from_str("only text"), plain_text()));
        assert_eq!((files_on(&board), text_on(&board).as_deref()), (None, Some("only text")));
    }

    /// Finder on one end and another program on the other. What `osascript` puts
    /// there itself is at times gone once it ends, for everybody.
    #[test]
    #[ignore = "takes the clipboard; run by `make clipboard`"]
    fn another_program_and_we_agree_through_the_real_clipboard() {
        let script = |lines: &[&str], path: &std::path::Path| {
            let mut asked = crate::workers::program::quiet("osascript");
            for line in lines {
                asked.args(["-e", line]);
            }
            let out = asked.arg(path).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap().trim_end().to_string()
        };
        for path in some_files() {
            script(&["on run argv", "set copied to POSIX file (item 1 of argv)", "tell application \"Finder\" to set the clipboard to copied", "end run"], &path);
            assert_eq!(files(), Some((false, vec![path.clone()])));
            put_files(false, std::slice::from_ref(&path), "").unwrap();
            let read = script(&["on run argv", "POSIX path of (the clipboard as «class furl»)", "end run"], &path);
            assert_eq!(PathBuf::from(read.trim_end_matches('/')), path);
        }
    }
}
