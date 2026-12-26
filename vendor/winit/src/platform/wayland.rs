//! # Wayland
//!
//! **Note:** Windows don't appear on Wayland until you draw/present to them.
//!
//! By default, Winit loads system libraries using `dlopen`. This can be
//! disabled by disabling the `"wayland-dlopen"` cargo feature.
//!
//! ## Client-side decorations
//!
//! Winit provides client-side decorations by default, but the behaviour can
//! be controlled with the following feature flags:
//!
//! * `wayland-csd-adwaita` (default).
//! * `wayland-csd-adwaita-crossfont`.
//! * `wayland-csd-adwaita-notitle`.

use std::ffi::c_void;
use std::ptr::NonNull;

use crate::event_loop::{ActiveEventLoop, EventLoop, EventLoopBuilder};
use crate::monitor::MonitorHandle;
use crate::window::{Window, WindowAttributes};

pub use crate::window::Theme;

// MURCI PATCH: dragging something *out of* the window. See
// `platform_impl/linux/wayland/seat/data_device/source.rs` for why this is a
// free function rather than a method on `Window`, and `vendor/PATCH.md` for
// what the patch is.
pub use crate::platform_impl::wayland::seat::data_device::source::{
    DragData, DragHandle, DragIcon,
};

/// MURCI PATCH: start dragging something out of the window the pointer
/// is currently holding a button down in.
///
/// `data` is what a drop will carry, best type first; `icon` is the picture
/// the compositor draws under the cursor for the length of the gesture, which
/// is the only way a drag is visible outside the window it started in — a
/// Wayland client is never told where its windows are on the desktop and
/// cannot put one anywhere, so it cannot draw the thing itself.
///
/// The drag is over when the returned handle says so, and until then the
/// compositor has the pointer: no pointer events arrive at all.
///
/// `top_edge` asks for [`DragHandle::at_top`]: whether it was let go of against
/// the top edge of a screen.
///
/// [`None`] when there is nothing to start: not a Wayland session, no button
/// down, no `wl_data_device_manager` on this compositor, or a drag already in
/// the air.
#[cfg(wayland_platform)]
pub fn start_drag(data: Vec<DragData>, icon: Option<DragIcon>, top_edge: bool) -> Option<DragHandle> {
    crate::platform_impl::wayland::seat::data_device::source::start_drag(data, icon, top_edge)
}

/// MURCI PATCH: come back into the session the compositor is keeping
/// this program's windows in, so each window is placed where it was left.
///
/// Called before the event loop is built — the session has to exist before the
/// first window is made — with whatever [`session_id`] said last time, or
/// [`None`] on a first ever run. Nothing on a compositor without
/// `xdg_session_manager_v1`, and nothing at all off Wayland.
///
/// There is no other way for a window to come back where it was here: a
/// Wayland client is never told where its windows are and cannot put one
/// anywhere, so the position it would write down is a position it never
/// learned. See `platform_impl/linux/wayland/types/session.rs`.
#[cfg(wayland_platform)]
pub fn set_session_id(id: Option<String>) {
    crate::platform_impl::wayland::types::session::set_session_id(id);
}

/// MURCI PATCH: what the *next* window this process makes is called in
/// the session, which is how the compositor knows which window's place to give
/// it back. Set it again before each window; [`None`] leaves the next window
/// out of the session, and it is placed as any new window is.
///
/// The program's to say rather than this layer's: nothing here can tell one
/// window of a program from another, and counting them in the order they are
/// made is wrong the first time a run makes a window the next run does not.
///
/// `fresh` says it is not the window that had the name last run, so it is not
/// to be given that one's place and size.
#[cfg(wayland_platform)]
pub fn set_toplevel_name(name: Option<String>, fresh: bool) {
    crate::platform_impl::wayland::types::session::set_toplevel_name(name, fresh);
}

/// MURCI PATCH: the session to ask for next time — the one restored, or
/// the one the compositor made for this run. Store it; hand it back to
/// [`set_session_id`] on the next start.
#[cfg(wayland_platform)]
pub fn session_id() -> Option<String> {
    crate::platform_impl::wayland::types::session::session_id()
}

/// MURCI PATCH: the leave to come forward the desktop gave a launch, used by
/// the next [`Window::focus_window`](crate::window::Window::focus_window) or the
/// next window made, whichever is first.
#[cfg(wayland_platform)]
pub fn set_activation_token(token: Option<String>) {
    crate::platform_impl::wayland::types::xdg_activation::set_token(token);
}

/// Additional methods on [`ActiveEventLoop`] that are specific to Wayland.
pub trait ActiveEventLoopExtWayland {
    /// True if the [`ActiveEventLoop`] uses Wayland.
    fn is_wayland(&self) -> bool;
}

impl ActiveEventLoopExtWayland for ActiveEventLoop {
    #[inline]
    fn is_wayland(&self) -> bool {
        self.p.is_wayland()
    }
}

/// Additional methods on [`EventLoop`] that are specific to Wayland.
pub trait EventLoopExtWayland {
    /// True if the [`EventLoop`] uses Wayland.
    fn is_wayland(&self) -> bool;
}

impl<T: 'static> EventLoopExtWayland for EventLoop<T> {
    #[inline]
    fn is_wayland(&self) -> bool {
        self.event_loop.is_wayland()
    }
}

/// Additional methods on [`EventLoopBuilder`] that are specific to Wayland.
pub trait EventLoopBuilderExtWayland {
    /// Force using Wayland.
    fn with_wayland(&mut self) -> &mut Self;

    /// Whether to allow the event loop to be created off of the main thread.
    ///
    /// By default, the window is only allowed to be created on the main
    /// thread, to make platform compatibility easier.
    fn with_any_thread(&mut self, any_thread: bool) -> &mut Self;
}

impl<T> EventLoopBuilderExtWayland for EventLoopBuilder<T> {
    #[inline]
    fn with_wayland(&mut self) -> &mut Self {
        self.platform_specific.forced_backend = Some(crate::platform_impl::Backend::Wayland);
        self
    }

    #[inline]
    fn with_any_thread(&mut self, any_thread: bool) -> &mut Self {
        self.platform_specific.any_thread = any_thread;
        self
    }
}

/// Additional methods on [`Window`] that are specific to Wayland.
///
/// [`Window`]: crate::window::Window
pub trait WindowExtWayland {
    /// Returns `xdg_toplevel` of the window or [`None`] if the window is X11 window.
    fn xdg_toplevel(&self) -> Option<NonNull<c_void>>;
}

impl WindowExtWayland for Window {
    #[inline]
    fn xdg_toplevel(&self) -> Option<NonNull<c_void>> {
        #[allow(clippy::single_match)]
        match &self.window {
            #[cfg(x11_platform)]
            crate::platform_impl::Window::X(_) => None,
            #[cfg(wayland_platform)]
            crate::platform_impl::Window::Wayland(window) => window.xdg_toplevel(),
        }
    }
}

/// Additional methods on [`WindowAttributes`] that are specific to Wayland.
pub trait WindowAttributesExtWayland {
    /// Build window with the given name.
    ///
    /// The `general` name sets an application ID, which should match the `.desktop`
    /// file distributed with your program. The `instance` is a `no-op`.
    ///
    /// For details about application ID conventions, see the
    /// [Desktop Entry Spec](https://specifications.freedesktop.org/desktop-entry-spec/desktop-entry-spec-latest.html#desktop-file-id)
    fn with_name(self, general: impl Into<String>, instance: impl Into<String>) -> Self;
}

impl WindowAttributesExtWayland for WindowAttributes {
    #[inline]
    fn with_name(mut self, general: impl Into<String>, instance: impl Into<String>) -> Self {
        self.platform_specific.name =
            Some(crate::platform_impl::ApplicationName::new(general.into(), instance.into()));
        self
    }
}

/// Additional methods on `MonitorHandle` that are specific to Wayland.
pub trait MonitorHandleExtWayland {
    /// Returns the inner identifier of the monitor.
    fn native_id(&self) -> u32;
}

impl MonitorHandleExtWayland for MonitorHandle {
    #[inline]
    fn native_id(&self) -> u32 {
        self.inner.native_identifier()
    }
}
