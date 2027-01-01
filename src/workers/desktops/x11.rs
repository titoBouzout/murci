//! Virtual desktops as X11 has them: numbers the window manager writes on the
//! root window and on each window, and a message to it to change one.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crossbeam_channel::Sender;
use x11rb::connection::Connection as _;
use x11rb::errors::ReplyError;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, EventMask, PropMode, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::{Area, Held, System};
use crate::state::action::Action;
use crate::state::window::WindowId;
use crate::user::session::Desktop;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        _NET_CURRENT_DESKTOP,
        _NET_FRAME_EXTENTS,
        _NET_NUMBER_OF_DESKTOPS,
        _NET_WM_DESKTOP,
        WM_STATE,
    }
}

/// On every desktop, as X11 spells it.
const ALL: u32 = u32::MAX;

/// Asked for by a program for its user, of the window manager.
const FROM_A_PROGRAM: u32 = 1;

#[derive(Clone)]
pub struct Desktops(Arc<Shared>);

struct Shared {
    x: RustConnection,
    root: Window,
    atoms: Atoms,
    windows: Mutex<HashMap<Window, Followed>>,
    actions: Sender<Action>,
}

struct Followed {
    window: WindowId,
    /// What is still to be done, once the window manager has taken it over.
    unsettled: Option<Option<u32>>,
}

impl Desktops {
    pub fn connect(actions: Sender<Action>) -> Result<Desktops, Box<dyn std::error::Error>> {
        let (x, screen) = x11rb::connect(None)?;
        let root = x.setup().roots[screen].root;
        let atoms = Atoms::new(&x)?.reply()?;
        let desktops = Desktops(Arc::new(Shared { x, root, atoms, windows: Mutex::default(), actions }));
        desktops.listen_to(root)?;
        desktops.say_shown()?;
        let listener = desktops.clone();
        crate::workers::start("x11", move || {
            while let Ok(event) = listener.0.x.wait_for_event() {
                if let Event::PropertyNotify(event) = event {
                    said(listener.changed(event.window, event.atom));
                }
            }
        });
        Ok(desktops)
    }

    fn windows(&self) -> MutexGuard<'_, HashMap<Window, Followed>> {
        self.0.windows.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn listen_to(&self, window: Window) -> Result<(), ReplyError> {
        let events = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        self.0.x.change_window_attributes(window, &events)?.check()
    }

    fn numbers(&self, window: Window, name: Atom) -> Result<Vec<u32>, ReplyError> {
        let reply = self.0.x.get_property(false, window, name, AtomEnum::ANY, 0, 4)?.reply()?;
        Ok(reply.value32().map(Iterator::collect).unwrap_or_default())
    }

    fn number(&self, window: Window, name: Atom) -> Result<Option<Desktop>, ReplyError> {
        let first = self.numbers(window, name)?.first().copied();
        Ok(first.map(|number| if number == ALL { Desktop::ALL } else { Desktop(number.into()) }))
    }

    fn say_shown(&self) -> Result<(), ReplyError> {
        let shown = self.number(self.0.root, self.0.atoms._NET_CURRENT_DESKTOP)?;
        let _ = self.0.actions.send(Action::DesktopShown(shown));
        Ok(())
    }

    fn changed(&self, window: Window, name: Atom) -> Result<(), ReplyError> {
        let atoms = &self.0.atoms;
        if window == self.0.root {
            return if name == atoms._NET_CURRENT_DESKTOP { self.say_shown() } else { Ok(()) };
        }
        if name == atoms.WM_STATE {
            return self.settle(window);
        }
        let Some(followed) = self.windows().get(&window).map(|followed| followed.window) else { return Ok(()) };
        if name == atoms._NET_WM_DESKTOP
            && let Some(desktop) = self.number(window, name)?
        {
            let _ = self.0.actions.send(Action::WindowDesktop(followed, desktop));
        }
        Ok(())
    }

    /// Send a window where it was, and into sight, the moment the window
    /// manager has it: before that it would be the one to place it.
    fn settle(&self, window: Window) -> Result<(), ReplyError> {
        if self.numbers(window, self.0.atoms.WM_STATE)?.is_empty() {
            return Ok(());
        }
        let Some(to) = self.windows().get_mut(&window).and_then(|followed| followed.unsettled.take()) else { return Ok(()) };
        if let Some(to) = to {
            let message = ClientMessageEvent::new(32, window, self.0.atoms._NET_WM_DESKTOP, [to, FROM_A_PROGRAM, 0, 0, 0]);
            self.0.x.send_event(false, self.0.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, message)?.check()?;
        } else {
            self.changed(window, self.0.atoms._NET_WM_DESKTOP)?;
        }
        self.bring_into_sight(window)
    }

    fn bring_into_sight(&self, window: Window) -> Result<(), ReplyError> {
        let x = &self.0.x;
        let shape = x.get_geometry(window)?.reply()?;
        let at = x.translate_coordinates(window, self.0.root, 0, 0)?.reply()?;
        let frame = self.numbers(window, self.0.atoms._NET_FRAME_EXTENTS)?;
        let [left, right, top, bottom] = <[u32; 4]>::try_from(frame).unwrap_or_default().map(|wide| wide as i32);
        let (x0, y0) = (i32::from(at.dst_x), i32::from(at.dst_y));
        let area = Area { left: x0 - left, top: y0 - top, right: x0 + i32::from(shape.width) + right, bottom: y0 + i32::from(shape.height) + bottom };
        let monitors = x.randr_get_monitors(self.0.root, true)?.reply()?.monitors;
        let screens: Vec<Area> = monitors
            .iter()
            .map(|on| (i32::from(on.x), i32::from(on.y), i32::from(on.width), i32::from(on.height)))
            .map(|(left, top, width, height)| Area { left, top, right: left + width, bottom: top + height })
            .collect();
        if let Some(to) = area.into_sight(&screens) {
            let inner = |from: i32, to: i32, frame: i32| (to - from - frame).max(1) as u32;
            let moved = ConfigureWindowAux::new()
                .x(to.left)
                .y(to.top)
                .width(inner(to.left, to.right, left + right))
                .height(inner(to.top, to.bottom, top + bottom));
            x.configure_window(window, &moved)?.check()?;
        }
        Ok(())
    }

    fn follow(&self, native: Window, held: &Held) -> Result<(), ReplyError> {
        // There may be fewer of them than there were.
        let count = self.numbers(self.0.root, self.0.atoms._NET_NUMBER_OF_DESKTOPS)?.first().copied().unwrap_or(ALL);
        let to = held.to.and_then(|to| if to == Desktop::ALL { Some(ALL) } else { u32::try_from(to.0).ok().filter(|to| *to < count) });
        self.windows().insert(native, Followed { window: held.window, unsettled: Some(to) });
        self.listen_to(native)?;
        // Read by the window manager as it takes the window over, so it is not
        // seen here first.
        if let Some(to) = to
            && self.numbers(native, self.0.atoms.WM_STATE)?.is_empty()
        {
            self.0.x.change_property32(PropMode::REPLACE, native, self.0.atoms._NET_WM_DESKTOP, AtomEnum::CARDINAL, &[to])?.check()?;
        }
        self.settle(native)
    }
}

/// A window closed while it was asked about is no news.
fn said(result: Result<(), ReplyError>) {
    match result {
        Err(ReplyError::X11Error(why)) if why.error_kind == x11rb::protocol::ErrorKind::Window || why.error_kind == x11rb::protocol::ErrorKind::Drawable => {}
        Err(why) => complain!("desktops: {why}"),
        Ok(()) => {}
    }
}

impl System for Desktops {
    fn meet(&mut self, held: &[Held]) {
        for held in held {
            if let Ok(native) = Window::try_from(held.native) {
                said(self.follow(native, held));
            }
        }
    }

    // It is said as it happens.
    fn look(&mut self, held: &[Held]) {
        self.windows().retain(|native, _| held.iter().any(|held| held.native == u64::from(*native)));
    }

    fn shown(&self, _: &[Held]) -> Option<Desktop> {
        self.number(self.0.root, self.0.atoms._NET_CURRENT_DESKTOP).ok().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};
    use x11rb::COPY_DEPTH_FROM_PARENT;

    /// A window that is never shown, with this test for its window manager.
    #[test]
    #[ignore = "needs an X server, which it draws nothing on; run with `make x11`"]
    fn a_window_goes_back_to_its_desktop_and_says_where_it_goes() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut desktops = Desktops::connect(tx).unwrap();
        let (x, screen) = x11rb::connect(None).unwrap();
        let atoms = Atoms::new(&x).unwrap().reply().unwrap();
        let native = x.generate_id().unwrap();
        let root = x.setup().roots[screen].root;
        x.create_window(COPY_DEPTH_FROM_PARENT, native, root, 10, 10, 200, 100, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new()).unwrap().check().unwrap();
        let read = |name| x.get_property(false, native, name, AtomEnum::ANY, 0, 1).unwrap().reply().unwrap().value32().and_then(|mut value| value.next());

        let window = WindowId(7);
        desktops.meet(&[Held { window, native: native.into(), to: Some(Desktop(0)) }]);
        assert_eq!(read(atoms._NET_WM_DESKTOP), Some(0), "for the window manager to read");
        assert!(desktops.windows()[&native].unsettled.is_some(), "it has not taken it over yet");

        let write = |name, value: &[u32]| x.change_property32(PropMode::REPLACE, native, name, AtomEnum::CARDINAL, value).unwrap().check().unwrap();
        write(atoms.WM_STATE, &[1, 0]);
        let told = || loop {
            match rx.recv_timeout(Duration::from_secs(5)).expect("it is said") {
                Action::WindowDesktop(of, desktop) => return (of, desktop),
                _ => continue,
            }
        };
        assert_eq!(told(), (window, Desktop(0)));
        write(atoms._NET_WM_DESKTOP, &[ALL]);
        assert_eq!(told(), (window, Desktop::ALL));
        assert!(desktops.windows()[&native].unsettled.is_none());

        // Closed meanwhile, and forgotten once it is not followed.
        x.destroy_window(native).unwrap().check().unwrap();
        desktops.meet(&[Held { window, native: native.into(), to: None }]);
        desktops.look(&[]);
        assert!(desktops.windows().is_empty());
    }
}
