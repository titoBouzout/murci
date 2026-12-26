//! The desktop as Windows has it: its shell, asked directly, and its clipboard.
//! No program stands between, so what fails can be said, and a name with a
//! space, a comma or an accent in it is only ever a name.

use std::ffi::{c_void, OsStr, OsString};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{GlobalFree, ERROR_CANCELLED, ERROR_NO_ASSOCIATION, ERROR_WRITE_FAULT, HANDLE, HGLOBAL, HWND};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Shell::{
    DragQueryFileW, IsUserAnAdmin, ILCreateFromPathW, ILFindLastID, ILFree, SHCreateDataObject, SHDoDragDrop, SHOpenFolderAndSelectItems, SHOpenWithDialog, ShellExecuteExW, DROPFILES,
    OAIF_ALLOW_REGISTRATION, OAIF_EXEC, OPENASINFO, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, SW_HIDE, SW_SHOWNORMAL};

fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// COM on this thread, which parts of the shell need, until it is dropped.
struct Com(bool);

impl Com {
    fn new() -> Com {
        // SAFETY: paired with `CoUninitialize` when it succeeds, on this thread.
        Com(unsafe { CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32) } >= 0)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: this thread's own, initialized in `new`.
            unsafe { CoUninitialize() }
        }
    }
}

fn said(code: i32) -> io::Result<()> {
    match code {
        0.. => Ok(()),
        // An error of Windows' own, inside of COM's.
        _ if (code as u32) >> 16 == 0x8007 => Err(io::Error::from_raw_os_error(code & 0xFFFF)),
        _ => Err(io::Error::other(format!("Windows answered {code:#010X}"))),
    }
}

/// Hand something to the shell: a file or an address to what opens it, or a
/// program to run in `dir`, with a console of its own if it wants one.
pub fn start(what: impl AsRef<OsStr>, args: &str, dir: Option<&Path>) -> io::Result<()> {
    execute(what.as_ref(), args.as_ref(), dir, SHELLEXECUTEINFOW { nShow: SW_SHOWNORMAL, ..Default::default() }).map(|_| ())
}

fn execute(what: &OsStr, args: &OsStr, dir: Option<&Path>, how: SHELLEXECUTEINFOW) -> io::Result<HANDLE> {
    let _com = Com::new();
    let (what, args, dir) = (wide(what), wide(args), dir.map(wide));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // This thread ends right after, and what goes wrong is ours to say.
        fMask: how.fMask | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: what.as_ptr(),
        lpParameters: args.as_ptr(),
        lpDirectory: dir.as_ref().map_or(std::ptr::null(), |dir| dir.as_ptr()),
        ..how
    };
    // SAFETY: every string ends in a zero and outlives the call.
    match unsafe { ShellExecuteExW(&mut info) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(info.hProcess),
    }
}

/// What this program is run again with to write a file as an administrator:
/// then the file that has the text, and the one to write.
pub const WRITE: &str = "--write-as-administrator";

/// Whether this process already has all the rights an administrator can give.
pub fn is_administrator() -> bool {
    // SAFETY: a plain question.
    unsafe { IsUserAnAdmin() != 0 }
}

/// Have what is in `text` written in `path` by an administrator, whom Windows
/// asks. `begun` once it has been allowed, for what it answers to be held
/// while it is written.
pub fn write_as_administrator<T>(text: &Path, path: &Path, begun: impl FnOnce() -> T) -> io::Result<()> {
    // No name on Windows has a quote in it, and neither of these ends in `\`.
    let mut args = OsString::from(WRITE);
    for name in [text, path] {
        args.push(" \"");
        args.push(name);
        args.push("\"");
    }
    let verb = wide("runas");
    let how = SHELLEXECUTEINFOW {
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: verb.as_ptr(),
        // The question comes up in front of the window that is, which is ours.
        // SAFETY: a plain question.
        hwnd: unsafe { GetForegroundWindow() },
        nShow: SW_HIDE,
        ..Default::default()
    };
    let process = execute(std::env::current_exe()?.as_os_str(), &args, None, how)?;
    let _task = begun();
    if process.is_null() {
        return Err(io::Error::other("Windows does not say what became of it"));
    }
    // SAFETY: the handle came with the process, and is closed once, here.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut code = 0;
    // SAFETY: open for as long as `process` is.
    let is_known = unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE);
        GetExitCodeProcess(process.as_raw_handle(), &mut code) != 0
    };
    match code {
        _ if !is_known => Err(io::Error::last_os_error()),
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code as i32)),
    }
}

/// What that process does. Zero, or the error Windows had for it.
pub fn write_for(text: &Path, path: &Path) -> i32 {
    let write = || {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        crate::disk::replace(path, |out| io::copy(&mut std::fs::File::open(text)?, out).map(|_| ()))
    };
    match write() {
        Ok(()) => 0,
        Err(why) => why.raw_os_error().unwrap_or(ERROR_WRITE_FAULT as i32),
    }
}

/// Open a file as a double click does, asking what with when nothing is said.
pub fn open(path: &Path) -> io::Result<()> {
    // An address is in no folder.
    match start(path, "", path.parent().filter(|_| path.is_absolute())) {
        Err(why) if why.raw_os_error() == Some(ERROR_NO_ASSOCIATION as i32) => open_with(path),
        // The question whether to run it was answered with no.
        Err(why) if why.raw_os_error() == Some(ERROR_CANCELLED as i32) => Ok(()),
        done => done,
    }
}

/// Ask what to open a file with.
pub fn open_with(path: &Path) -> io::Result<()> {
    let _com = Com::new();
    let file = wide(path);
    let asked = OPENASINFO { pcszFile: file.as_ptr(), pcszClass: std::ptr::null(), oaifInFlags: OAIF_ALLOW_REGISTRATION | OAIF_EXEC };
    // SAFETY: the name ends in a zero and outlives the call; no window is its parent.
    match said(unsafe { SHOpenWithDialog(std::ptr::null_mut(), &asked) }) {
        Err(why) if why.raw_os_error() == Some(ERROR_CANCELLED as i32) => Ok(()),
        done => done,
    }
}

/// A place as the shell names it.
struct Item(*mut ITEMIDLIST);

impl Item {
    fn new(path: &Path) -> io::Result<Item> {
        let name = wide(path);
        // SAFETY: the name ends in a zero; what comes back is checked and freed.
        let item = unsafe { ILCreateFromPathW(name.as_ptr()) };
        match item.is_null() {
            true => Err(io::Error::new(io::ErrorKind::NotFound, format!("{}: not found", path.display()))),
            false => Ok(Item(item)),
        }
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: made by the shell in `new`, and freed once.
        unsafe { ILFree(self.0) }
    }
}

/// Show these selected in the file manager, a window for each folder.
pub fn reveal(paths: &[PathBuf]) -> io::Result<()> {
    let _com = Com::new();
    for (folder, inside) in by_folder(paths) {
        let folder = Item::new(folder)?;
        let items = inside.into_iter().map(Item::new).collect::<io::Result<Vec<_>>>()?;
        // SAFETY: the items are alive to the end of this turn of the loop.
        let names: Vec<*const ITEMIDLIST> = items.iter().map(|item| unsafe { ILFindLastID(item.0) }.cast_const()).collect();
        // SAFETY: the folder, and as many items in it as are said.
        said(unsafe { SHOpenFolderAndSelectItems(folder.0, names.len() as u32, names.as_ptr(), 0) })?;
    }
    Ok(())
}

fn by_folder(paths: &[PathBuf]) -> Vec<(&Path, Vec<&Path>)> {
    let mut folders: Vec<(&Path, Vec<&Path>)> = Vec::new();
    for path in paths {
        let Some(folder) = path.parent() else { continue };
        match folders.iter_mut().find(|(known, _)| *known == folder) {
            Some((_, inside)) => inside.push(path),
            None => folders.push((folder, vec![path])),
        }
    }
    folders
}

/// The terminals there may be, best first, by where they are: looked for by
/// name, one lying in the folder it is to start in could be found instead.
pub fn terminals() -> Vec<(PathBuf, &'static str)> {
    let system = std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32"));
    let app = std::env::var_os("LOCALAPPDATA").map(|local| PathBuf::from(local).join(r"Microsoft\WindowsApps\wt.exe"));
    let there = |path: &PathBuf| path.is_file();
    [
        // Told to start here: it goes by its profile's folder otherwise.
        (app.filter(there), "-d ."),
        (crate::workers::program::on_path("pwsh"), ""),
        (system.as_ref().map(|system| system.join(r"WindowsPowerShell\v1.0\powershell.exe")).filter(there), ""),
        (system.map(|system| system.join("cmd.exe")).filter(there), ""),
    ]
    .into_iter()
    .filter_map(|(program, args)| Some((program?, args)))
    .collect()
}

/// Memory another program can be handed, holding these bytes.
fn global(bytes: &[u8]) -> io::Result<HGLOBAL> {
    // SAFETY: as many bytes are written as were asked for.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
        if memory.is_null() {
            return Err(io::Error::last_os_error());
        }
        let at = GlobalLock(memory);
        if at.is_null() {
            let why = io::Error::last_os_error();
            GlobalFree(memory);
            return Err(why);
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len());
        GlobalUnlock(memory);
        Ok(memory)
    }
}

/// The clipboard, open until it is dropped: nobody else can use it meanwhile.
struct Clipboard;

impl Clipboard {
    /// Another program may have it, for a moment.
    fn open() -> io::Result<Clipboard> {
        for _ in 0..20 {
            // SAFETY: no window of ours; closed when this is dropped.
            if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                return Ok(Clipboard);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(io::Error::last_os_error())
    }

    fn put(&self, format: u32, bytes: &[u8]) -> io::Result<()> {
        let memory = global(bytes)?;
        // SAFETY: the memory is the clipboard's once it takes it, ours to free
        // if it does not.
        unsafe {
            if SetClipboardData(format, memory).is_null() {
                let why = io::Error::last_os_error();
                GlobalFree(memory);
                return Err(why);
            }
        }
        Ok(())
    }

    fn data(&self, format: u32) -> Option<HANDLE> {
        // SAFETY: the clipboard is open, and keeps what it answers with.
        let data = unsafe { GetClipboardData(format) };
        (!data.is_null()).then_some(data)
    }

    fn bytes(&self, format: u32) -> Option<Vec<u8>> {
        let data = self.data(format)?;
        // SAFETY: locked while it is copied, and no more than its size is.
        unsafe {
            let at = GlobalLock(data);
            if at.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(at.cast::<u8>(), GlobalSize(data)).to_vec();
            GlobalUnlock(data);
            Some(bytes)
        }
    }

    fn files(&self) -> Vec<PathBuf> {
        // SAFETY: a list of files is what this format holds.
        self.data(u32::from(CF_HDROP)).map_or_else(Vec::new, |drop| unsafe { names_in(drop) })
    }
}

/// The files in what `CF_HDROP` holds.
///
/// # Safety
/// It has to be that.
unsafe fn names_in(drop: HANDLE) -> Vec<PathBuf> {
    // SAFETY: asked for its length first, then each name's, then the name.
    let count = unsafe { DragQueryFileW(drop, u32::MAX, std::ptr::null_mut(), 0) };
    (0..count)
        .map(|n| unsafe {
            let mut name = vec![0; DragQueryFileW(drop, n, std::ptr::null_mut(), 0) as usize + 1];
            let long = DragQueryFileW(drop, n, name.as_mut_ptr(), name.len() as u32) as usize;
            PathBuf::from(OsString::from_wide(&name[..long]))
        })
        .collect()
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        // SAFETY: opened in `open`, by this thread.
        unsafe { CloseClipboard() };
    }
}

/// Whether files are to be moved or copied, as Explorer writes and reads it.
fn effect() -> u32 {
    let name = wide("Preferred DropEffect");
    // SAFETY: the name ends in a zero.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// Put files on the clipboard, and their names for whoever wants text.
pub fn put_files(cut: bool, paths: &[PathBuf], plain: &str) -> io::Result<()> {
    let clipboard = Clipboard::open()?;
    // SAFETY: the clipboard is open.
    if unsafe { EmptyClipboard() } == 0 {
        return Err(io::Error::last_os_error());
    }
    clipboard.put(u32::from(CF_HDROP), &dropped(paths))?;
    let moved = if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
    clipboard.put(effect(), &moved.to_le_bytes())?;
    let text: Vec<u8> = wide(plain).into_iter().flat_map(u16::to_le_bytes).collect();
    clipboard.put(u32::from(CF_UNICODETEXT), &text)
}

/// `CF_HDROP`: where the names start and how they are written, then each with
/// a zero after it, and one more at the end.
fn dropped(paths: &[PathBuf]) -> Vec<u8> {
    let names = paths.iter().flat_map(wide).chain([0]).flat_map(u16::to_le_bytes);
    let mut bytes = vec![0; size_of::<DROPFILES>()];
    bytes[..4].copy_from_slice(&(size_of::<DROPFILES>() as u32).to_le_bytes());
    let is_wide = std::mem::offset_of!(DROPFILES, fWide);
    bytes[is_wide..is_wide + 4].copy_from_slice(&1u32.to_le_bytes());
    bytes.extend(names);
    bytes
}

/// The part of COM's `IDataObject` used here, in its order.
#[repr(C)]
struct DataObjectCalls {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
    get_data_here: usize,
    query_get_data: usize,
    get_canonical_format: usize,
    set_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *const STGMEDIUM, i32) -> HRESULT,
}

/// What a drag carries: the shell's own object, holding what it is given.
struct DataObject(*mut c_void);

const FILES: FORMATETC =
    FORMATETC { cfFormat: CF_HDROP, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT, lindex: -1, tymed: TYMED_HGLOBAL as u32 };

impl DataObject {
    /// Only names are written: no disk is asked about them.
    fn of(paths: &[PathBuf]) -> io::Result<DataObject> {
        const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
        let mut object = std::ptr::null_mut();
        // SAFETY: nothing is in it yet, and it is answered in `object`.
        said(unsafe { SHCreateDataObject(std::ptr::null(), 0, std::ptr::null(), std::ptr::null_mut(), &IID_IDATAOBJECT, &mut object) })?;
        let object = DataObject(object);
        let memory = global(&dropped(paths))?;
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL as u32, u: STGMEDIUM_0 { hGlobal: memory }, pUnkForRelease: std::ptr::null_mut() };
        // SAFETY: the memory is the object's once it takes it, ours to free if it does not.
        said(unsafe { (object.calls().set_data)(object.0, &FILES, &medium, 1) }).inspect_err(|_| unsafe {
            GlobalFree(memory);
        })?;
        Ok(object)
    }

    fn calls(&self) -> &DataObjectCalls {
        // SAFETY: an object of COM starts with where its calls are.
        unsafe { &**self.0.cast::<*const DataObjectCalls>() }
    }
}

impl Drop for DataObject {
    fn drop(&mut self) {
        // SAFETY: held once by us; whoever it was given to holds it as well.
        unsafe { (self.calls().release)(self.0) };
    }
}

/// Carry files from this window to where the button is let go of, which is
/// when this returns. For copying: a file open here stays where it is.
pub fn drag(window: HWND, paths: &[PathBuf]) -> io::Result<()> {
    let object = DataObject::of(paths)?;
    let mut done = DROPEFFECT_NONE;
    // SAFETY: a window of this thread, on which `winit` has started OLE. With no
    // source of ours the shell's own is used, and its picture.
    said(unsafe { SHDoDragDrop(window, object.0, std::ptr::null_mut(), DROPEFFECT_COPY | DROPEFFECT_LINK, &mut done) })
}

/// The files on it, and whether they were cut.
pub fn files() -> Option<(bool, Vec<PathBuf>)> {
    let clipboard = Clipboard::open().ok()?;
    let paths = clipboard.files();
    let effect = clipboard.bytes(effect()).and_then(|bytes| Some(u32::from_le_bytes(*bytes.first_chunk()?)));
    // Explorer says both of a copy: only what says nothing but move is a cut.
    let cut = effect.is_some_and(|effect| effect & DROPEFFECT_MOVE != 0 && effect & DROPEFFECT_COPY == 0);
    (!paths.is_empty()).then_some((cut, paths))
}

pub fn text() -> Option<String> {
    let bytes = Clipboard::open().ok()?.bytes(u32::from(CF_UNICODETEXT))?;
    let units: Vec<u16> = bytes.as_chunks().0.iter().map(|unit| u16::from_le_bytes(*unit)).take_while(|unit| *unit != 0).collect();
    let text = String::from_utf16_lossy(&units);
    (!text.trim().is_empty()).then_some(text)
}

/// Take a cut off the clipboard, if these are still the files it holds.
pub fn spend(pasted: &[PathBuf]) {
    let Ok(clipboard) = Clipboard::open() else { return };
    if clipboard.files().iter().any(|path| pasted.contains(path)) {
        // SAFETY: the clipboard is open. Left as it is, it is pasted again.
        unsafe { EmptyClipboard() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_shown_is_shown_a_folder_at_a_time() {
        let paths = [r"C:\a\one", r"C:\b\two", r"C:\a\three", r"C:\"].map(PathBuf::from);
        let folders = by_folder(&paths);
        assert_eq!(folders, [(Path::new(r"C:\a"), vec![paths[0].as_path(), paths[2].as_path()]), (Path::new(r"C:\b"), vec![paths[1].as_path()])]);
    }

    #[test]
    fn a_place_the_shell_knows_is_found_and_one_that_is_not_is_said() {
        let root = crate::testing::temp_path("shell items");
        let odd = root.join("a, b & ünï.txt");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&odd, "").unwrap();
        let _com = Com::new();
        assert!(Item::new(&odd).is_ok());
        assert_eq!(Item::new(&root.join("none")).map(|_| ()).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(start(root.join("none.murci"), "", None).is_err());
    }

    /// One is on every Windows there is, and each is where it is said to be.
    #[test]
    fn a_terminal_is_there_and_named_whole() {
        let found = terminals();
        assert!(found.iter().any(|(program, _)| program.ends_with("cmd.exe")));
        assert!(found.iter().all(|(program, _)| program.is_absolute()), "{found:?}");
    }

    /// What another program is handed by a drag, read as it reads it.
    #[test]
    fn a_drag_carries_the_files_by_any_name() {
        let _com = Com::new();
        let long = format!(r"C:\{}\x.rs", "deep\\".repeat(80));
        let paths = [r"C:\a, b\ünï 中.txt", r"\\nas\x\two", &long].map(PathBuf::from);
        let object = DataObject::of(&paths).unwrap();
        for _ in 0..2 {
            let mut medium = STGMEDIUM::default();
            said(unsafe { (object.calls().get_data)(object.0, &FILES, &mut medium) }).unwrap();
            assert_eq!(unsafe { names_in(medium.u.hGlobal) }, paths);
            unsafe { windows_sys::Win32::System::Ole::ReleaseStgMedium(&mut medium) };
        }
    }

    /// Everything on it, there and back, without the desktop's own.
    #[test]
    #[ignore = "takes the clipboard; run by `make clipboard`"]
    fn files_go_there_and_back_through_the_real_clipboard() {
        let paths = [r"C:\a, b\ünï.txt", r"\\nas\x\two"].map(PathBuf::from);
        for cut in [true, false] {
            put_files(cut, &paths, "plain\nnames").unwrap();
            assert_eq!(files(), Some((cut, paths.to_vec())));
            assert_eq!(text().as_deref(), Some("plain\nnames"));
        }
        spend(&[PathBuf::from(r"C:\another")]);
        assert!(files().is_some(), "another's are left");
        spend(&paths[..1]);
        assert_eq!((files(), text()), (None, None));
    }
}
