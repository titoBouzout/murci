use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::core::{IUnknown, GUID, HRESULT};
use windows_sys::Win32::Foundation::{CloseHandle, DV_E_FORMATETC, HWND, POINT, POINTL, S_OK};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenElevationType, TokenElevationTypeFull, TOKEN_QUERY,
};
use windows_sys::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
use windows_sys::Win32::System::Ole::{
    ReleaseStgMedium, CF_HDROP, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    ChangeWindowMessageFilterEx, MSGFLT_ALLOW, WM_COPYDATA, WM_DROPFILES,
};

use tracing::debug;

use crate::platform_impl::platform::definitions::{
    IDataObjectVtbl, IDropTarget, IDropTargetVtbl, IUnknownVtbl,
};
use crate::platform_impl::platform::WindowId;

use crate::dpi::PhysicalPosition;
use crate::event::{takes_dropped_text, Event};
use crate::window::WindowId as RootWindowId;

#[repr(C)]
pub struct FileDropHandlerData {
    pub interface: IDropTarget,
    refcount: AtomicUsize,
    window: HWND,
    send_event: Box<dyn Fn(Event<()>)>,
    cursor_effect: u32,
    // MURCI PATCH: it carries text to be taken.
    is_text: bool,
    hovered_is_valid: bool, /* If the currently hovered item is not valid there must not be any
                             * `HoveredFileCancelled` emitted */
}

pub struct FileDropHandler {
    pub data: *mut FileDropHandlerData,
}

#[allow(non_snake_case)]
impl FileDropHandler {
    pub fn new(window: HWND, send_event: Box<dyn Fn(Event<()>)>) -> FileDropHandler {
        let data = Box::new(FileDropHandlerData {
            interface: IDropTarget { lpVtbl: &DROP_TARGET_VTBL as *const IDropTargetVtbl },
            refcount: AtomicUsize::new(1),
            window,
            send_event,
            cursor_effect: DROPEFFECT_NONE,
            is_text: false,
            hovered_is_valid: false,
        });
        FileDropHandler { data: Box::into_raw(data) }
    }

    // Implement IUnknown
    pub unsafe extern "system" fn QueryInterface(
        _this: *mut IUnknown,
        _riid: *const GUID,
        _ppvObject: *mut *mut c_void,
    ) -> HRESULT {
        // This function doesn't appear to be required for an `IDropTarget`.
        // An implementation would be nice however.
        unimplemented!();
    }

    pub unsafe extern "system" fn AddRef(this: *mut IUnknown) -> u32 {
        let drop_handler_data = unsafe { Self::from_interface(this) };
        let count = drop_handler_data.refcount.fetch_add(1, Ordering::Release) + 1;
        count as u32
    }

    pub unsafe extern "system" fn Release(this: *mut IUnknown) -> u32 {
        let drop_handler = unsafe { Self::from_interface(this) };
        let count = drop_handler.refcount.fetch_sub(1, Ordering::Release) - 1;
        if count == 0 {
            // Destroy the underlying data
            drop(unsafe { Box::from_raw(drop_handler as *mut FileDropHandlerData) });
        }
        count as u32
    }

    pub unsafe extern "system" fn DragEnter(
        this: *mut IDropTarget,
        pDataObj: *const IDataObject,
        _grfKeyState: u32,
        pt: POINTL,
        pdwEffect: *mut u32,
    ) -> HRESULT {
        use crate::event::WindowEvent::HoveredFile;
        let drop_handler = unsafe { Self::from_interface(this) };
        let hdrop = unsafe {
            Self::iterate_filenames(pDataObj, |filename| {
                drop_handler.send_event(Event::WindowEvent {
                    window_id: RootWindowId(WindowId(drop_handler.window)),
                    event: HoveredFile(filename),
                });
            })
        };
        drop_handler.is_text =
            hdrop.is_none() && takes_dropped_text() && unsafe { has_text(pDataObj) };
        drop_handler.hovered_is_valid = hdrop.is_some() || drop_handler.is_text;
        drop_handler.text_is_at(pt);
        drop_handler.cursor_effect =
            if drop_handler.hovered_is_valid { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        unsafe {
            *pdwEffect = drop_handler.cursor_effect;
        }

        S_OK
    }

    pub unsafe extern "system" fn DragOver(
        this: *mut IDropTarget,
        _grfKeyState: u32,
        pt: POINTL,
        pdwEffect: *mut u32,
    ) -> HRESULT {
        let drop_handler = unsafe { Self::from_interface(this) };
        drop_handler.text_is_at(pt);
        unsafe {
            *pdwEffect = drop_handler.cursor_effect;
        }

        S_OK
    }

    pub unsafe extern "system" fn DragLeave(this: *mut IDropTarget) -> HRESULT {
        use crate::event::WindowEvent::HoveredFileCancelled;
        let drop_handler = unsafe { Self::from_interface(this) };
        if drop_handler.hovered_is_valid {
            drop_handler.send_event(Event::WindowEvent {
                window_id: RootWindowId(WindowId(drop_handler.window)),
                event: HoveredFileCancelled,
            });
        }

        S_OK
    }

    pub unsafe extern "system" fn Drop(
        this: *mut IDropTarget,
        pDataObj: *const IDataObject,
        _grfKeyState: u32,
        pt: POINTL,
        pdwEffect: *mut u32,
    ) -> HRESULT {
        use crate::event::WindowEvent::DroppedFile;
        let drop_handler = unsafe { Self::from_interface(this) };
        if drop_handler.is_text {
            use crate::event::WindowEvent::{DroppedText, HoveredFileCancelled};
            // Never the move it may ask for: what it is dragged from stays.
            unsafe { *pdwEffect = DROPEFFECT_COPY };
            let event = match unsafe { text_of(pDataObj) } {
                Some(text) => DroppedText(text, drop_handler.place(pt)),
                None => HoveredFileCancelled,
            };
            drop_handler.send_event(Event::WindowEvent {
                window_id: RootWindowId(WindowId(drop_handler.window)),
                event,
            });
            return S_OK;
        }
        let hdrop = unsafe {
            Self::iterate_filenames(pDataObj, |filename| {
                drop_handler.send_event(Event::WindowEvent {
                    window_id: RootWindowId(WindowId(drop_handler.window)),
                    event: DroppedFile(filename),
                });
            })
        };
        if let Some(hdrop) = hdrop {
            unsafe { DragFinish(hdrop) };
        }

        S_OK
    }

    unsafe fn from_interface<'a, InterfaceT>(this: *mut InterfaceT) -> &'a mut FileDropHandlerData {
        unsafe { &mut *(this as *mut _) }
    }

    unsafe fn iterate_filenames<F>(data_obj: *const IDataObject, callback: F) -> Option<HDROP>
    where
        F: Fn(PathBuf),
    {
        let drop_format = FORMATETC {
            cfFormat: CF_HDROP,
            ptd: ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        };

        let mut medium = unsafe { std::mem::zeroed() };
        let get_data_fn = unsafe { (*(*data_obj).cast::<IDataObjectVtbl>()).GetData };
        let get_data_result = unsafe { get_data_fn(data_obj as *mut _, &drop_format, &mut medium) };
        if get_data_result >= 0 {
            let hdrop = unsafe { medium.u.hGlobal as HDROP };

            // The second parameter (0xFFFFFFFF) instructs the function to return the item count
            let item_count = unsafe { DragQueryFileW(hdrop, 0xffffffff, ptr::null_mut(), 0) };

            for i in 0..item_count {
                // Get the length of the path string NOT including the terminating null character.
                // Previously, this was using a fixed size array of MAX_PATH length, but the
                // Windows API allows longer paths under certain circumstances.
                let character_count =
                    unsafe { DragQueryFileW(hdrop, i, ptr::null_mut(), 0) as usize };
                let str_len = character_count + 1;

                // Fill path_buf with the null-terminated file name
                let mut path_buf = Vec::with_capacity(str_len);
                unsafe {
                    DragQueryFileW(hdrop, i, path_buf.as_mut_ptr(), str_len as u32);
                    path_buf.set_len(str_len);
                }

                callback(OsString::from_wide(&path_buf[0..character_count]).into());
            }

            Some(hdrop)
        } else if get_data_result == DV_E_FORMATETC {
            // If the dropped item is not a file this error will occur.
            // In this case it is OK to return without taking further action.
            debug!("Error occurred while processing dropped/hovered item: item is not a file.");
            None
        } else {
            debug!("Unexpected error occurred while processing dropped/hovered item.");
            None
        }
    }
}

/// MURCI PATCH: whether this process was given an administrator's rights that
/// the user's other programs, Explorer among them, do not have.
pub fn is_raised() -> bool {
    let mut token = 0;
    let mut kind = 0i32;
    let mut size = std::mem::size_of::<i32>() as u32;
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let kind_ptr = (&mut kind as *mut i32).cast();
        let known = GetTokenInformation(token, TokenElevationType, kind_ptr, size, &mut size);
        CloseHandle(token);
        known != 0 && kind == TokenElevationTypeFull
    }
}

/// MURCI PATCH: have files dropped here told by `WM_DROPFILES`. Windows keeps an
/// ordinary program's `IDropTarget` calls from a raised one, and lets through the
/// messages that are named.
pub fn take_dropped_files(window: HWND) {
    // What carries the names over, which windows-sys has no name for.
    const WM_COPYGLOBALDATA: u32 = 0x0049;
    for message in [WM_DROPFILES, WM_COPYDATA, WM_COPYGLOBALDATA] {
        unsafe { ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, ptr::null_mut()) };
    }
    unsafe { DragAcceptFiles(window, 1) };
}

/// The files of a `WM_DROPFILES`, which are then let go of.
pub fn dropped_files(drop: HDROP) -> Vec<PathBuf> {
    unsafe {
        let count = DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0);
        let files = (0..count)
            .map(|n| {
                let mut name = vec![0; DragQueryFileW(drop, n, ptr::null_mut(), 0) as usize + 1];
                let long = DragQueryFileW(drop, n, name.as_mut_ptr(), name.len() as u32) as usize;
                OsString::from_wide(&name[..long]).into()
            })
            .collect();
        DragFinish(drop);
        files
    }
}

/// MURCI PATCH: text, as Windows writes it.
const TEXT: FORMATETC = FORMATETC {
    cfFormat: CF_UNICODETEXT,
    ptd: ptr::null_mut(),
    dwAspect: DVASPECT_CONTENT,
    lindex: -1,
    tymed: TYMED_HGLOBAL as u32,
};

unsafe fn has_text(data_obj: *const IDataObject) -> bool {
    let query = unsafe { (*(*data_obj).cast::<IDataObjectVtbl>()).QueryGetData };
    unsafe { query(data_obj as *mut _, &TEXT) == S_OK }
}

unsafe fn text_of(data_obj: *const IDataObject) -> Option<String> {
    let mut medium = unsafe { std::mem::zeroed() };
    let get_data = unsafe { (*(*data_obj).cast::<IDataObjectVtbl>()).GetData };
    if unsafe { get_data(data_obj as *mut _, &TEXT, &mut medium) } < 0 {
        return None;
    }
    let held = unsafe { medium.u.hGlobal };
    let start = unsafe { GlobalLock(held) }.cast::<u16>();
    let text = (!start.is_null()).then(|| {
        // No further than what was handed over, whether or not it ends in a nought.
        let most = unsafe { GlobalSize(held) } / 2;
        let units = unsafe { std::slice::from_raw_parts(start, most) };
        let end = units.iter().position(|unit| *unit == 0).unwrap_or(most);
        String::from_utf16_lossy(&units[..end])
    });
    unsafe {
        GlobalUnlock(held);
        ReleaseStgMedium(&mut medium);
    }
    text.filter(|text| !text.is_empty())
}

impl FileDropHandlerData {
    /// A place on the screen, in the window.
    fn place(&self, at: POINTL) -> PhysicalPosition<f64> {
        let mut point = POINT { x: at.x, y: at.y };
        unsafe { ScreenToClient(self.window, &mut point) };
        PhysicalPosition::new(point.x.into(), point.y.into())
    }

    fn text_is_at(&self, at: POINTL) {
        if self.is_text {
            self.send_event(Event::WindowEvent {
                window_id: RootWindowId(WindowId(self.window)),
                event: crate::event::WindowEvent::HoveredText(self.place(at)),
            });
        }
    }

    fn send_event(&self, event: Event<()>) {
        (self.send_event)(event);
    }
}

impl Drop for FileDropHandler {
    fn drop(&mut self) {
        unsafe {
            FileDropHandler::Release(self.data as *mut IUnknown);
        }
    }
}

static DROP_TARGET_VTBL: IDropTargetVtbl = IDropTargetVtbl {
    parent: IUnknownVtbl {
        QueryInterface: FileDropHandler::QueryInterface,
        AddRef: FileDropHandler::AddRef,
        Release: FileDropHandler::Release,
    },
    DragEnter: FileDropHandler::DragEnter,
    DragOver: FileDropHandler::DragOver,
    DragLeave: FileDropHandler::DragLeave,
    Drop: FileDropHandler::Drop,
};
