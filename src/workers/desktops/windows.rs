//! Virtual desktops as Windows has them: a COM object of its shell, which knows
//! each by a GUID and says nothing unless it is asked.

use std::ffi::c_void;
use std::io;

use crossbeam_channel::Sender;
use windows_sys::core::{BOOL, GUID, HRESULT};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use super::{Held, System};
use crate::state::action::Action;
use crate::user::session::Desktop;
use crate::workers::os::windows::{said, Com};

const MANAGER: GUID = GUID::from_u128(0xaa509086_5ca9_4c25_8f95_589d3c07b48a);
const IMANAGER: GUID = GUID::from_u128(0xa5cd92ff_29be_454c_8d04_d82879fb3f1b);

/// `IVirtualDesktopManager`, which `windows-sys` has no names for.
#[repr(C)]
struct Methods {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    is_on_current: unsafe extern "system" fn(*mut c_void, HWND, *mut BOOL) -> HRESULT,
    desktop_of: unsafe extern "system" fn(*mut c_void, HWND, *mut GUID) -> HRESULT,
    move_to: unsafe extern "system" fn(*mut c_void, HWND, *const GUID) -> HRESULT,
}

pub struct Desktops {
    manager: *mut c_void,
    actions: Sender<Action>,
    // Dropped after the manager is let go of.
    _com: Com,
}

fn number(guid: &GUID) -> u128 {
    u128::from(guid.data1) << 96 | u128::from(guid.data2) << 80 | u128::from(guid.data3) << 64 | u128::from(u64::from_be_bytes(guid.data4))
}

impl Desktops {
    /// On the thread it is used on.
    pub fn new(actions: Sender<Action>) -> io::Result<Desktops> {
        let com = Com::new();
        let mut manager = std::ptr::null_mut();
        // SAFETY: both names outlive the call, and what comes back is released once, on drop.
        said(unsafe { CoCreateInstance(&MANAGER, std::ptr::null_mut(), CLSCTX_ALL, &IMANAGER, &mut manager) })?;
        Ok(Desktops { manager, actions, _com: com })
    }

    fn methods(&self) -> &Methods {
        // SAFETY: a COM object starts with a pointer to its methods, which live as long as it does.
        unsafe { &**self.manager.cast::<*const Methods>() }
    }

    /// `None` for a window that has none, being closed or not shown yet.
    fn desktop_of(&self, window: HWND) -> Option<Desktop> {
        let mut guid = GUID::from_u128(0);
        // SAFETY: the object is alive, and the GUID outlives the call.
        said(unsafe { (self.methods().desktop_of)(self.manager, window, &mut guid) }).ok()?;
        Some(Desktop(number(&guid))).filter(|desktop| desktop.0 != 0)
    }

    /// A window is on a desktop once it is shown, which is after its first
    /// frame, and Windows does not say when.
    fn wait_for(&self, window: HWND) {
        for _ in 0..40 {
            if self.desktop_of(window).is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    fn is_shown(&self, window: HWND) -> bool {
        let mut is_shown = 0;
        // SAFETY: as above.
        said(unsafe { (self.methods().is_on_current)(self.manager, window, &mut is_shown) }).is_ok() && is_shown != 0
    }
}

impl Drop for Desktops {
    fn drop(&mut self) {
        // SAFETY: it was ours since `new`, and is not used again.
        unsafe { (self.methods().release)(self.manager) };
    }
}

impl System for Desktops {
    fn meet(&mut self, held: &[Held]) {
        for held in held {
            let window = held.native as usize as HWND;
            self.wait_for(window);
            // A desktop that was removed is refused, and the window stays.
            if let Some(to) = held.to
                && self.desktop_of(window) != Some(to)
                // SAFETY: the object is alive, and the GUID outlives the call.
                && let Err(why) = said(unsafe { (self.methods().move_to)(self.manager, window, &GUID::from_u128(to.0)) })
            {
                eprintln!("desktops: {why}");
            }
        }
    }

    fn look(&mut self, held: &[Held]) {
        let mut shown = None;
        for held in held {
            let window = held.native as usize as HWND;
            let Some(desktop) = self.desktop_of(window) else { continue };
            if self.is_shown(window) {
                shown = Some(desktop);
            }
            shown = shown.or(Some(Desktop::NONE));
            let _ = self.actions.send(Action::WindowDesktop(held.window, desktop));
        }
        let _ = self.actions.send(Action::DesktopShown(shown));
    }

    // Only told of a window that is on it, as one just made is.
    fn shown(&self, made: &[Held]) -> Option<Desktop> {
        let window = made.first()?.native as usize as HWND;
        self.wait_for(window);
        self.desktop_of(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_is_the_number_its_guid_is() {
        for n in [0xaa509086_5ca9_4c25_8f95_589d3c07b48a, 1, u128::MAX] {
            assert_eq!(number(&GUID::from_u128(n)), n);
        }
    }

    /// A window nobody has is on no desktop, and asking does no harm.
    #[test]
    fn a_window_that_is_not_there_is_on_none() {
        let (tx, rx) = crossbeam_channel::unbounded();
        // No shell to ask, as over SSH.
        let Ok(mut desktops) = Desktops::new(tx) else { return };
        desktops.look(&[Held { window: crate::state::window::WindowId(1), native: 1, to: None }]);
        assert!(matches!(rx.try_recv(), Ok(Action::DesktopShown(None))));
    }
}
