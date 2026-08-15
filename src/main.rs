mod app;
mod git;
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
    // reloaded whenever the file changes; these two cannot be, so changing one
    // of them restarts the editor — see `restart` at the bottom of this file.
    // Before a window is made, and before any of it is read: if this install
    // is already running, this launch is that process's. It opens the folder
    // and the files, raises itself, and we exit without ever painting a frame.
    //
    // One process is what makes one file one buffer — a rope cannot be shared
    // across processes, and neither can an undo history, the places remembered
    // on the way out, or a language server. Windows are viewports of one
    // process and cost nothing, so there is nothing a second process was for.
    //
    // Absolute paths only: the process on the other end has a working
    // directory of its own.
    let args: Vec<std::path::PathBuf> = std::env::args()
        .skip(1)
        .map(|arg| app::path_arg(&arg))
        .filter(|path| path.exists())
        .map(|path| std::fs::canonicalize(&path).unwrap_or(path))
        .collect();
    if workers::ipc::handoff(&args) {
        return Ok(());
    }

    let settings = user::settings::Settings::load();

    // And the session, here rather than in `App::new`, for one field of it:
    // how big the window was and where. A window is *built* with its size, so
    // that answer is needed before there is a window to ask — read once and
    // handed on, so the file is not read twice on the way up.
    let session = user::session::Session::load();
    let geometry = session.as_ref().map(|s| s.geometry).unwrap_or_default();

    let mut viewport = egui::ViewportBuilder::default()
            .with_inner_size(geometry.size().unwrap_or([1400.0, 880.0]))
            .with_maximized(geometry.maximized)
            .with_min_inner_size([700.0, 420.0])
            .with_title(crate::state::window::NAME)
            // No title bar by default: the tab strip is one. It carries the
            // window's close button and the blank end of it drags the window,
            // which is the whole of what a title bar does — and a second bar
            // above it would only repeat the name of the file the active tab
            // is already showing.
            .with_decorations(settings.window_decorations)
            // The launcher's icon and the window's are one file, so the task
            // switcher shows what the desktop entry showed.
            .with_icon(ui::icon::app_icon());
    // Where it was, when the platform is one that says. Left off entirely
    // rather than passed a placeholder: an unset position is the window
    // manager placing the window, which is what a first ever start wants.
    if let Some(pos) = geometry.pos() {
        viewport = viewport.with_position(pos);
    }
    let options = eframe::NativeOptions {
        // OpenGL, not wgpu: it is 345 ms of the 450 this used to take to reach
        // its first frame, spent enumerating every graphics device on the
        // machine before a window could be shown. `Cargo.toml` says the rest.
        renderer: eframe::Renderer::Glow,
        viewport,
        event_loop_builder: display_server(settings.display_server.as_deref()),
        ..Default::default()
    };
    let result = eframe::run_native(
        "text-editor",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, session)))),
    );

    // A preference changed that is answered when a window is *made* — the
    // decorations, the display server — so the editor is starting again to
    // wear it. Here, after the event loop has ended: the window is gone, the
    // ipc socket has been taken down, and everything the next process reads
    // (the session, the unsaved buffers, the settings) has been written.
    if result.is_ok() && app::wants_restart() {
        restart();
    }
    result
}

/// Become the editor again, with the arguments this one was given.
///
/// On unix that is `exec`: the same process id, the same place in the desktop's
/// idea of what is running, and no window of ours alive at any moment to fight
/// with the new one over the ipc socket. It returns only on failure, and then
/// the failure is the ordinary one — the editor has exited, having saved
/// everything, and the user starts it again themselves.
fn restart() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    command.args(std::env::args_os().skip(1));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = command.exec();
        eprintln!("restart: {err}");
    }
    #[cfg(not(unix))]
    if let Err(err) = command.spawn() {
        eprintln!("restart: {err}");
    }
}

/// Force one of the two Linux backends, when `settings.json` names one.
///
/// The reason anybody would: what a window is allowed to know about itself.
/// Wayland never tells a client where its window is on the desktop and gives
/// it no way to put one anywhere, so the ghost that follows the pointer while
/// a tab is carried out of the window cannot be placed there and is not shown
/// — `ui::Ghost::at` is `None`, and the gesture goes invisible at the edge.
/// Under X11, XWayland included, both are ordinary and the tab stays under the
/// pointer the whole way. What it costs is XWayland's scaling, so this is a
/// choice the user makes rather than one made for them.
///
/// Dragging a file *in* from a file manager is no longer one of the reasons:
/// `vendor/winit` binds the `wl_data_device` upstream's Wayland backend never
/// had, so a drop arrives on both.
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
