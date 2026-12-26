//! Files on the clipboard of a Mac: an item for each, with its address, as
//! Finder writes them and reads them.

use std::io;
use std::path::PathBuf;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString};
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
        .map(|path| PathBuf::from(path.to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Files with names that take some care, on the disk.
    fn some_files() -> Vec<PathBuf> {
        let folder = crate::testing::temp_path("pasteboard");
        std::fs::create_dir_all(folder.join("a folder")).unwrap();
        // A Mac's temporary folder is behind a link.
        let folder = crate::disk::real(&folder).unwrap();
        let names = ["plain.txt", "100% #1?.txt", "ünï 文.txt", "a \"quoted\" 'name'"];
        let mut paths: Vec<PathBuf> = names.iter().map(|name| folder.join(name)).collect();
        for path in &paths {
            std::fs::write(path, "").unwrap();
        }
        paths.push(folder.join("a folder"));
        paths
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

    /// Another program on each end, by the same types Finder uses.
    #[test]
    #[ignore = "takes the clipboard; run by `make clipboard`"]
    fn another_program_and_we_agree_through_the_real_clipboard() {
        let script = |lines: &[&str], path: &std::path::Path| {
            let mut asked = Command::new("osascript");
            for line in lines {
                asked.args(["-e", line]);
            }
            let out = asked.arg(path).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap().trim_end().to_string()
        };
        for path in some_files() {
            script(&["on run argv", "set the clipboard to POSIX file (item 1 of argv)", "end run"], &path);
            assert_eq!(files(), Some((false, vec![path.clone()])));
            put_files(false, std::slice::from_ref(&path), "").unwrap();
            let read = script(&["on run argv", "POSIX path of (the clipboard as «class furl»)", "end run"], &path);
            assert_eq!(PathBuf::from(read.trim_end_matches('/')), path);
        }
    }
}
