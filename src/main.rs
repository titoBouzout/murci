mod app;
mod keymap;
mod panels;
mod state;
mod syntax;
mod tabs;
mod ui;
mod user;
mod workers;

fn main() -> eframe::Result<()> {
    // Two of the preferences have to be answered before there is a window to
    // ask them about: what a window is made *of* is decided when it is made.
    // Everything else in `settings.json` is read again by `App::new` and
    // reloaded whenever the file changes; these two take a restart, and say so
    // in the file.
    // Before anything is read: an install that predates the editor being
    // portable still keeps its files in the home directory, and this is the
    // one moment where moving them into the install cannot race a reader.
    user::adopt_legacy();

    let settings = user::settings::Settings::load();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([700.0, 420.0])
            .with_title("text-editor")
            // No title bar by default: the tab strip is one. It carries the
            // window's close button and the blank end of it drags the window,
            // which is the whole of what a title bar does — and a second bar
            // above it would only repeat the name of the file the active tab
            // is already showing.
            .with_decorations(settings.window_decorations)
            // The launcher's icon and the window's are one file, so the task
            // switcher shows what the desktop entry showed.
            .with_icon(ui::icon::app_icon()),
        event_loop_builder: display_server(settings.display_server.as_deref()),
        ..Default::default()
    };
    eframe::run_native(
        "text-editor",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}

/// Force one of the two Linux backends, when `settings.json` names one.
///
/// The reason anybody would: winit has no drag-and-drop implementation for
/// Wayland — there is no `data_device` in its Wayland backend at all — so a
/// file dragged out of a file manager is refused by the compositor and the
/// editor never hears that a drop was attempted. Under X11, XWayland included,
/// the drop arrives and `ui::dropped` opens it. What it costs is XWayland's
/// scaling, so this is a choice the user makes rather than one made for them.
#[cfg(target_os = "linux")]
fn display_server(which: Option<&str>) -> Option<eframe::EventLoopBuilderHook> {
    use winit::platform::wayland::EventLoopBuilderExtWayland;
    use winit::platform::x11::EventLoopBuilderExtX11;

    match which.map(str::to_ascii_lowercase).as_deref() {
        Some("x11") => Some(Box::new(|builder| {
            builder.with_x11();
        })),
        Some("wayland") => Some(Box::new(|builder| {
            builder.with_wayland();
        })),
        // Anything else, including nothing: whatever the session runs.
        _ => None,
    }
}

#[cfg(not(target_os = "linux"))]
fn display_server(_which: Option<&str>) -> Option<eframe::EventLoopBuilderHook> {
    None
}
