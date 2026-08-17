//! Wayland protocol implementation boilerplate.

pub mod cursor;
pub mod kwin_blur;
// TEXT-EDITOR PATCH: the compositor's own memory of where a window was.
pub mod session;
pub mod wp_fractional_scaling;
pub mod wp_viewporter;
pub mod xdg_activation;
