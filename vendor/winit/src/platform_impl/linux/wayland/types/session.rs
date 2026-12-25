//! MURCI PATCH: `xdg-session-management-v1`, so a window comes back
//! where the user left it.
//!
//! A Wayland client is never told where its windows are and cannot put one
//! anywhere: `set_outer_position` is a documented no-op on this backend, and
//! there is no request in `xdg-shell` that means "here". So a program that
//! writes down its own geometry — as every program that restores a session
//! does — writes down a position it never learned and asks for one nobody
//! honours, and the compositor places the window wherever its own policy says.
//! On KDE that is the middle of the screen.
//!
//! This protocol is the display server's answer to that, and it inverts the
//! arrangement: the *compositor* remembers, per toplevel, where the window was
//! and what state it was in, keyed by a session string it hands the client and
//! a name the client gives each window. The client asks for the state back
//! before the toplevel is first committed, and the restore arrives as part of
//! the initial configure — which is the only moment a window's position can be
//! decided at all here.
//!
//! What a window is called is the program's to say, through
//! [`set_toplevel_name`] just before it makes the window: this layer has
//! nothing that identifies a window from one run to the next, and counting
//! them in creation order would be wrong the first time a window is made that
//! the next run does not make again — a preferences window, say, which would
//! shift the name of every window after it and hand a place back to the wrong
//! one. A window created without a name is simply not part of the session, and
//! is placed by the compositor as any new window is.
//!
//! Absent on a compositor that does not implement it, and then everything here
//! does nothing at all — which is the state every other compositor is in
//! today.

use std::sync::{Mutex, OnceLock};

use sctk::globals::GlobalData;
use sctk::reexports::client::globals::{BindError, GlobalList};
use sctk::reexports::client::{delegate_dispatch, Connection, Dispatch, Proxy, QueueHandle};
use sctk::reexports::protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

use crate::platform_impl::wayland::state::WinitState;

/// The client side of the protocol, generated from the copy of upstream's XML
/// in `protocols/`. Bindings for it are not in `wayland-protocols` 0.32 — the
/// crate ships the XML and no module for it — so it is generated here the same
/// way that crate generates its own.
#[allow(
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    unused_imports,
    missing_docs,
    clippy::all
)]
pub mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::xdg::shell::client::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::xdg::shell::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/xdg-session-management-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocols/xdg-session-management-v1.xml");
}

use protocol::xdg_session_manager_v1::{Reason, XdgSessionManagerV1};
use protocol::xdg_session_v1::{self, XdgSessionV1};
use protocol::xdg_toplevel_session_v1::{self, XdgToplevelSessionV1};

/// The session string the program asked to come back into, and the one it
/// should write down for next time.
///
/// Two statics rather than an argument threaded through window attributes: the
/// session is one per *process* and has to exist before the first window is
/// made, which is before any window attributes are seen. `wanted` is set by
/// the program from whatever it stored last time; `learned` starts as that and
/// becomes the compositor's own string when it makes a new session, so asking
/// for it is always the right thing to store whether this run restored or
/// started one.
fn wanted() -> &'static Mutex<Option<String>> {
    static WANTED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    WANTED.get_or_init(Default::default)
}

fn learned() -> &'static Mutex<Option<String>> {
    static LEARNED: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    LEARNED.get_or_init(Default::default)
}

/// What the next window made is called in the session. A static for the same
/// reason the session is one: window attributes are the program's own type,
/// shared with every other backend, and a name that means something only here
/// has no business in it.
fn naming() -> &'static Mutex<Option<(String, bool)>> {
    static NAMING: OnceLock<Mutex<Option<(String, bool)>>> = OnceLock::new();
    NAMING.get_or_init(Default::default)
}

/// Name the *next* window this process makes, so the compositor puts it back
/// where the window of that name was left. Set it again before each window;
/// [`None`] leaves the next window out of the session altogether. `fresh` is a
/// window that is not the one of that name last run: what was kept is dropped.
pub fn set_toplevel_name(name: Option<String>, fresh: bool) {
    *naming().lock().unwrap() = name.map(|name| (name, fresh));
}

/// Come back into this session, if the compositor still has it. Called before
/// the event loop is built; after that the session already exists and this has
/// no effect.
pub fn set_session_id(id: Option<String>) {
    *wanted().lock().unwrap() = id.clone();
    *learned().lock().unwrap() = id;
}

/// The session to ask for next time: the one restored, or the one the
/// compositor made. [`None`] where the compositor has no such thing.
pub fn session_id() -> Option<String> {
    learned().lock().unwrap().clone()
}

/// The session every window of this process is a toplevel of.
#[derive(Debug)]
pub struct SessionState {
    /// Kept rather than destroyed after the session is made: destroying the
    /// manager is allowed and leaves the session alone, but there is nothing
    /// to gain by finding out which compositors agree.
    _manager: XdgSessionManagerV1,
    session: XdgSessionV1,
}

impl SessionState {
    pub fn new(
        globals: &GlobalList,
        queue_handle: &QueueHandle<WinitState>,
    ) -> Result<Self, BindError> {
        let manager: XdgSessionManagerV1 = globals.bind(queue_handle, 1..=1, GlobalData)?;
        let wanted = wanted().lock().unwrap().clone();
        // A launch is a launch; only a run that has a session string to come
        // back into is restoring one. A string the compositor no longer knows
        // is treated as none, and the session is made fresh.
        let reason = match wanted.is_some() {
            true => Reason::SessionRestore,
            false => Reason::Launch,
        };
        let session = manager.get_session(reason, wanted, queue_handle, GlobalData);
        Ok(Self { _manager: manager, session })
    }

    /// Ask for this toplevel's window management state back, before it is
    /// committed for the first time — which is the only moment the request is
    /// allowed, and the only one at which a position can still be decided.
    ///
    /// Nothing for a window the program did not name: it is one this run has
    /// and the next may not, and a name it made up would be a place handed
    /// back to the wrong window.
    ///
    /// The returned object is the handle for renaming and removing the
    /// toplevel's state, neither of which anything here does, so it is left
    /// for the connection to drop with everything else at exit.
    pub fn restore(&mut self, toplevel: &XdgToplevel, queue_handle: &QueueHandle<WinitState>) {
        let Some((name, fresh)) = naming().lock().unwrap().clone() else {
            return;
        };
        if fresh {
            self.session.remove_toplevel(name.clone());
        }
        let _ = self.session.restore_toplevel(toplevel, name, queue_handle, ());
    }
}

impl Dispatch<XdgSessionManagerV1, GlobalData, WinitState> for SessionState {
    fn event(
        _: &mut WinitState,
        _: &XdgSessionManagerV1,
        _: <XdgSessionManagerV1 as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
        unreachable!("no events defined for xdg_session_manager_v1");
    }
}

impl Dispatch<XdgSessionV1, GlobalData, WinitState> for SessionState {
    fn event(
        _: &mut WinitState,
        _: &XdgSessionV1,
        event: <XdgSessionV1 as Proxy>::Event,
        _: &GlobalData,
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
        match event {
            // No state was restored and a session was made instead. Its string
            // is what the program stores to come back into next time.
            xdg_session_v1::Event::Created { session_id } => {
                *learned().lock().unwrap() = Some(session_id);
            },
            // Something came back. The string we asked with is still the one
            // to store, so there is nothing to do but say so.
            xdg_session_v1::Event::Restored => {
                tracing::debug!("xdg session restored");
            },
            // Another client took the session over. Everything here is inert
            // from now on; the windows are unaffected.
            xdg_session_v1::Event::Replaced => {
                tracing::debug!("xdg session replaced by another client");
            },
        }
    }
}

impl Dispatch<XdgToplevelSessionV1, (), WinitState> for SessionState {
    fn event(
        _: &mut WinitState,
        _: &XdgToplevelSessionV1,
        event: <XdgToplevelSessionV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<WinitState>,
    ) {
        match event {
            // The configure about to arrive is the one that puts this window
            // back where it was.
            xdg_toplevel_session_v1::Event::Restored => {
                tracing::debug!("xdg toplevel session restored");
            },
        }
    }
}

delegate_dispatch!(WinitState: [XdgSessionManagerV1: GlobalData] => SessionState);
delegate_dispatch!(WinitState: [XdgSessionV1: GlobalData] => SessionState);
delegate_dispatch!(WinitState: [XdgToplevelSessionV1: ()] => SessionState);
