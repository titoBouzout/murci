// A GUI on Windows: without this every launch opens a console window beside it.
#![cfg_attr(windows, windows_subsystem = "windows")]

// Before the others, which use its macro.
#[macro_use]
mod logfile;
mod app;
mod disk;
mod git;
mod keymap;
mod launch;
mod panels;
mod state;
mod syntax;
mod tabs;
#[cfg(test)]
mod hygiene;
#[cfg(test)]
mod listing;
#[cfg(test)]
mod testing;
mod ui;
mod user;
mod workers;

fn main() -> eframe::Result<()> {
    #[cfg(windows)]
    if let [_, asked, pid] = std::env::args_os().collect::<Vec<_>>().as_slice()
        && asked == workers::program::windows::INTERRUPT
    {
        let is_done = pid.to_str().and_then(|pid| pid.parse().ok()).is_some_and(workers::program::windows::interrupt_console_of);
        std::process::exit(if is_done { 0 } else { 1 });
    }
    if let [_, asked, text, path] = std::env::args_os().collect::<Vec<_>>().as_slice()
        && asked == workers::os::administrator::WRITE
    {
        std::process::exit(workers::os::administrator::write_for(text.as_ref(), path.as_ref()));
    }
    if let [_, asked, address] = std::env::args_os().collect::<Vec<_>>().as_slice()
        && asked == workers::lsp::RELAY
    {
        std::process::exit(workers::lsp::relay(&address.to_string_lossy()));
    }
    if launch::asks_version(std::env::args_os().skip(1)) {
        let version = format!("{} {}\n", state::window::NAME, env!("CARGO_PKG_VERSION"));
        #[cfg(windows)]
        let said = app::native::say_in_terminal(&version);
        #[cfg(not(windows))]
        let said = std::io::Write::write_all(&mut std::io::stdout(), version.as_bytes());
        std::process::exit(if said.is_ok() { 0 } else { 1 });
    }
    #[cfg(any(windows, target_os = "macos"))]
    app::native::print_to_log();
    // Two of the preferences have to be answered before there is a window to
    // ask them about: what a window is made *of* is decided when it is made.
    // Everything else is reloaded whenever its file changes; these two cannot
    // be, so changing one of them restarts the editor (`restart`).
    // Before a window is made, and before any of it is read: if this install
    // is already running, this launch is that process's. It opens the folder
    // and the files, raises itself, and we exit without ever painting a frame.
    //
    // One process is what makes one file one buffer — a rope cannot be shared
    // across processes, and neither can an undo history, the places remembered
    // on the way out, or a language server. Windows are viewports of one
    // process and cost nothing, so there is nothing a second process was for.
    //
    // Real, absolute names only: the process on the other end has a working
    // directory of its own.
    let mut launch = launch::Launch::parse(std::env::args_os().skip(1), piped, cfg!(windows));
    launch.token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    for folder in launch.folders().filter(|_| launch.wait) {
        complain!("murci: --wait is for files, {} is only opened", folder.display());
    }
    let peer = workers::ipc::handoff(&launch);
    if peer == workers::ipc::Peer::Took || workers::ipc::start_and_wait(&launch) {
        return Ok(());
    }
    #[cfg(unix)]
    if workers::ipc::start_and_leave(&launch) {
        return Ok(());
    }
    let is_alone = peer != workers::ipc::Peer::Silent;
    logfile::open(is_alone);
    launch::leave_folder();
    #[cfg(target_os = "macos")]
    {
        app::on_macos::refuse_the_unwanted();
        app::on_macos::open_many_files();
        app::on_macos::refuse_system_tabs();
    }

    // Handed on whole, complaints included: the running editor has a status
    // line to say them on, and does not read the files again.
    let read = user::settings::Settings::load(&Default::default());

    // And the session, here rather than in `App::new`, for one field of it:
    // how big the window was and where. A window is *built* with its size, so
    // that answer is needed before there is a window to ask — read once and
    // handed on, so the file is not read twice on the way up.
    let (session, session_lost) = match is_alone {
        true => user::session::Session::load(),
        false => {
            user::session::stay_apart();
            (None, Some("another Murci has it and does not answer, so this one starts without it".to_string()))
        }
    };
    let session = session.map(|session| if launch.is_bare() { session.without_missing() } else { session });
    let geometry = session.as_ref().map(|s| s.geometry).unwrap_or_default();

    // And, on Wayland, the one answer about a window that is not ours to
    // give: where it goes. A client there is never told where its windows are
    // and cannot put one anywhere — `with_position` below is a no-op and the
    // compositor places the window by its own policy, which on KDE is the
    // middle of the screen. `xdg-session-management-v1` is that display
    // server's own answer: the compositor remembers where each window of a
    // session was and puts it back as it is mapped, so what the editor stores
    // is the name of the session rather than a rectangle. Before the event
    // loop, because the session has to exist before the first window is made.
    #[cfg(target_os = "linux")]
    {
        winit::platform::wayland::set_session_id(
            session.as_ref().and_then(|s| s.wayland_session.clone()),
        );
        // And the window about to be made is the first one, which is what the
        // session file's top-level fields are about. Every other window names
        // itself in the frame loop, just before it is shown.
        winit::platform::wayland::set_toplevel_name(Some(crate::state::window::FIRST.session_name()), false);
    }

    let mut viewport = egui::ViewportBuilder::default()
            .with_inner_size(geometry.size().unwrap_or([1400.0, 880.0]))
            .with_maximized(geometry.maximized)
            .with_min_inner_size([700.0, 420.0])
            .with_title(crate::state::window::NAME)
            .with_app_id(app::APP_ID)
            // The launcher's icon and the window's are one file, so the task
            // switcher shows what the desktop entry showed.
            .with_icon(ui::icon::default_app_icon());
            // No title bar by default: the tab strip is one. It carries the
            // window's close button and the blank end of it drags the window,
            // which is the whole of what a title bar does — and a second bar
            // above it would only repeat the name of the file the active tab
            // is already showing.
    viewport = app::framed(viewport, &read.settings);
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
        // Its own lookup waits on the UI thread; `workers::glyphs` asks
        // instead. See `App::new`.
        system_font_fallback: false,
        viewport,
        event_loop_builder: display_server(read.settings.display_server.as_deref()),
        ..Default::default()
    };
    let result = eframe::run_native(
        app::APP_ID,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, read, (session, session_lost), launch)))),
    );

    // Drivers with no OpenGL, nearly always: a remote desktop, a bare machine.
    #[cfg(any(windows, target_os = "macos"))]
    if let Err(why) = &result {
        app::native::say(state::window::NAME, &format!("No window could be opened: {why}\n\nMurci draws with OpenGL, which this computer's graphics driver has to offer."));
    }
    match &result {
        Ok(()) => logfile::note("Murci ends"),
        Err(why) => complain!("no window could be opened: {why}"),
    }
    logfile::flush();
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

/// What is on the other end of the pipe, to its end.
fn piped() -> String {
    let mut bytes = Vec::new();
    if let Err(error) = std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut bytes) {
        complain!("murci: the pipe ended early: {error}");
    }
    String::from_utf8(bytes).unwrap_or_else(|not_text| String::from_utf8_lossy(not_text.as_bytes()).into_owned())
}

/// Become the editor again, with the arguments this one was given.
///
/// On unix that is `exec`: the same process id, the same place in the desktop's
/// idea of what is running, and no window of ours alive at any moment to fight
/// with the new one over the ipc socket. It returns only on failure, and then
/// the failure is the ordinary one — the editor has exited, having saved
/// everything, and the user starts it again themselves.
fn restart() {
    let Ok(exe) = launch::program() else {
        return;
    };
    let mut command = std::process::Command::new(exe);
    // The pipe was read, and what came through it is in the session.
    command.args(std::env::args_os().skip(1).filter(|arg| arg != "-"));
    if let Some(folder) = launch::folder() {
        command.current_dir(folder);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = command.exec();
        complain!("restart: {err}");
    }
    #[cfg(not(unix))]
    if let Err(err) = command.spawn() {
        complain!("restart: {err}");
    }
}

/// Force one of the two Linux backends, when `settings.json` names one.
///
/// The reason anybody would is no longer drag and drop. Wayland never tells a
/// client where its window is on the desktop and gives it no way to put one
/// anywhere, so a ghost window cannot be placed under the pointer there and
/// upstream winit's Wayland backend had no `wl_data_device` at all — between
/// them, a file dragged in was refused and a tab dragged out went invisible at
/// the edge. `vendor/winit` answers both: a drop arrives, and the compositor
/// carries the ghost, which is that display server's own way of doing it.
///
/// What is left is the ordinary reason to pin a backend — a compositor that
/// misbehaves, or XWayland's scaling, which is a thing to *avoid* rather than
/// to reach for. So this stays, and stays the user's choice.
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
