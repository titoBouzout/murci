//! The frame loop, and the only place the three phases meet.
//!
//! 1. drain worker replies
//! 2. render — a pure function of state, returning intents
//! 3. apply the intents
//!
//! Nothing else in the program mutates `AppState`, and the UI thread never
//! takes a lock or touches the filesystem.

#[cfg(target_os = "macos")]
pub mod on_macos;
#[cfg(windows)]
pub mod on_windows;
#[cfg(target_os = "macos")]
pub use on_macos as native;
#[cfg(windows)]
pub use on_windows as native;

use crossbeam_channel::Receiver;

/// The file for what is printed when nobody reads it.
pub fn log() -> std::io::Result<std::fs::File> {
    let folder = crate::user::dir().ok_or(std::io::ErrorKind::NotFound)?;
    open_log(&folder.join("log.txt"))
}

/// What is printed there goes after what was, until that is long: then it
/// starts over.
fn open_log(log: &std::path::Path) -> std::io::Result<std::fs::File> {
    const ENOUGH: u64 = 1024 * 1024;
    let is_long = std::fs::metadata(log).is_ok_and(|meta| meta.len() > ENOUGH);
    // The first run of all has no user folder yet.
    if let Some(folder) = log.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::OpenOptions::new().create(true).append(!is_long).write(true).truncate(is_long).open(log)
}

use crate::state::action::{Action, ClipOp};
use crate::state::{AppState, ClipboardJob};
use crate::ui;
use crate::user::session::{Geometry, Session};
use crate::state::window::WindowId;
use crate::workers::Workers;

/// Whether the process, once the event loop is over, is to start again.
///
/// A flag read by `main` rather than an exec done here: `on_exit` runs with the
/// window still up, the ipc socket still listening and the session half
/// written, and a replacement started at that moment would hand its files
/// straight back to the process that is dying and then find the socket gone.
/// After `run_native` returns there is nothing left of this process but the
/// files it wrote, which is exactly what a new one wants to read.
static RESTART: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Is the editor quitting in order to come straight back?
pub fn wants_restart() -> bool {
    RESTART.load(std::sync::atomic::Ordering::Relaxed)
}

/// How long the focus has to be elsewhere for the user to have been: going from
/// one window of ours to another it is briefly nobody's.
const ELSEWHERE: std::time::Duration = std::time::Duration::from_secs(1);

pub struct App {
    state: AppState,
    workers: Workers,
    inbox: Receiver<Action>,
    /// Last zoom pushed into egui, so we only push it when it changes.
    applied_zoom: f32,
    /// The fonts the atlas was built from, and how many of the fonts
    /// found for missing characters it holds (a list that only grows), for
    /// the same reason.
    applied_fonts: (crate::workers::fonts::Wanted, usize),
    /// The colours egui's own frames — menus, tooltips, the shadow under a
    /// popup — were last dressed in, as the key that says which scheme and
    /// when it was read. Windows may wear different ones, so this is per
    /// *pass* rather than per frame, and only when it changed: see `dress`.
    applied_scheme: (u64, u64, bool),
    /// Whether the desktop is being listened to for its light or dark mode.
    #[cfg(target_os = "linux")]
    is_listening: bool,
    /// The icon the root window wears.
    applied_icon: std::sync::Arc<egui::IconData>,
    /// And the size egui's own text styles were last set to, for the same
    /// reason: it is a window's, so it is per pass rather than per frame.
    applied_ui_font: f32,
    handed: Handed,
    /// Whether the windows this process got are Wayland surfaces, asked once
    /// of the first one. Two things a window is asked to do — come back from
    /// minimized, and take the focus — are refused there and nowhere else, so
    /// this is what says whether asking for attention instead is the honest
    /// answer or a taskbar left flashing on a window already in front.
    wayland: bool,
    /// The windows `workers::desktops` was told of, by what the system calls them.
    followed: Vec<(WindowId, u64)>,
    /// Since when no window of ours has had the focus.
    away: Option<std::time::Instant>,
    /// A drag the compositor is carrying for us.
    ///
    /// On Wayland the ghost cannot be a window of ours — a client is never
    /// told where its windows are on the desktop and cannot put one anywhere —
    /// so the picture is handed to the compositor, which draws it under the
    /// cursor itself. From that moment the pointer is the compositor's: no
    /// pointer events arrive at all, the button release included, so this is
    /// how the drag's end is heard about. `None` everywhere else and whenever
    /// nothing is in the air.
    #[cfg(target_os = "linux")]
    compositor_drag: Option<CompositorDrag>,
    /// The windows there were when new ones were last looked for.
    #[cfg(any(windows, target_os = "macos"))]
    looked_after: Vec<WindowId>,
}

/// Is this window a Wayland surface? Asked of the real handle rather than of
/// `WAYLAND_DISPLAY`, which says what the session offers and not what winit
/// chose — `display_server` in `settings.json` can send us to X11 while a
/// Wayland compositor is right there.
#[cfg(target_os = "linux")]
fn on_wayland(cc: &eframe::CreationContext<'_>) -> bool {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    matches!(
        cc.window_handle().map(|handle| handle.as_raw()),
        Ok(RawWindowHandle::Wayland(_))
    )
}

#[cfg(not(target_os = "linux"))]
fn on_wayland(_cc: &eframe::CreationContext<'_>) -> bool {
    false
}

/// A window with the frame the settings ask for. Without the desktop's title
/// bar the tab bar is one, and on a Mac the system's buttons are over it.
pub fn framed(builder: egui::ViewportBuilder, settings: &crate::user::settings::Settings) -> egui::ViewportBuilder {
    match cfg!(target_os = "macos") && !settings.window_decorations {
        true => builder.with_decorations(true).with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false),
        false => builder.with_decorations(settings.window_decorations),
    }
}

impl App {
    /// `session` is what `main` read on its way to building the window — it
    /// needed the size out of it before there was a window at all, and reading
    /// the file a second time here would be one read of the disk per start for
    /// an answer already in hand. `settings` is the same: what a window is made
    /// of is in them.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: crate::user::settings::Read,
        (mut session, session_lost): (Option<Session>, Option<String>),
        launch: crate::launch::Launch,
    ) -> Self {
        let (workers, inbox) = Workers::new();
        // A worker reply is only seen by a frame, so a worker reply has to be
        // able to cause one.
        workers.wakes(&cc.egui_ctx);
        let state = AppState::default();
        state.theme().apply(&cc.egui_ctx, false);
        // Before anything is drawn: it rebuilds the font atlas, and every
        // glyph in the chrome comes out of it.
        ui::icon::install(&cc.egui_ctx, &Default::default(), &[]);
        // What egui asks when no font has a character: answered by a worker,
        // never by the frame (`workers::glyphs`).
        cc.egui_ctx.add_plugin(ui::in_order::InOrder::default());
        cc.egui_ctx.set_font_providers(vec![workers.glyphs.provider()]);
        // Zoom and quit are commands in the keymap; egui's own chords for them
        // would run behind it (an unbound Ctrl+Q still quitting) and skip `settings.zoom`.
        cc.egui_ctx.options_mut(|o| {
            o.zoom_with_keyboard = false;
            o.quit_shortcuts.clear();
            // Nor a wheel: one nothing is bound to scrolls, whatever is held.
            o.input_options.zoom_modifier = egui::Modifiers::NONE;
        });

        let mut app = App {
            #[cfg(target_os = "linux")]
            compositor_drag: None,
            #[cfg(any(windows, target_os = "macos"))]
            looked_after: Vec::new(),
            state,
            workers,
            inbox,
            applied_zoom: 1.0,
            applied_fonts: Default::default(),
            applied_scheme: (0, 0, false),
            #[cfg(target_os = "linux")]
            is_listening: false,
            applied_icon: ui::icon::default_app_icon(),
            applied_ui_font: 0.0,
            handed: Handed::default(),
            wayland: on_wayland(cc),
            followed: Vec::new(),
            away: None,
        };

        #[cfg(windows)]
        if let Some(scale) = on_windows::text_scale() {
            app.state.apply(Action::SystemTextScale(scale), &app.workers);
        }
        // The user's maps, layered over the built-in ones.
        app.state.load_settings(settings, &app.workers);

        // Where the editor was in the files it has been in. Read here, before
        // the first frame and before anything can be opened, for the same
        // reason the session is: the very next thing this function may do is
        // open a file from the command line, and a place that arrives after
        // the tab does is a view that jumps under the user. One read of a file
        // with a ceiling on its size, on the startup path that already reads
        // the session and the settings — never from the frame loop.
        let places = crate::user::places::Places::load();
        app.state
            .apply(Action::RestorePlaces(Box::new(places)), &app.workers);
        // And the colours the files that were open were drawn in, on a thread
        // of its own: a megabyte to decode is not worth delaying the first
        // frame or the reads of those files for, and whichever arrives second
        // is where they meet (`AppState::adopt_saved_highlights`).
        let tx = app.workers.actions.clone();
        crate::workers::start("app", move || { let _task = crate::state::progress::Work::new("Reading the colors of the last session").passing().start(&tx);
            let store = crate::user::highlights::Store::load();
            let _ = tx.send(Action::RestoreHighlights(Box::new(store)));
        });

        if let Some(why) = session_lost {
            eprintln!("session: {why}");
            crate::state::progress::Work::new("Reading the session").start(&app.workers.actions).fail(why);
        }

        // Then the folders of the user folder, on a thread of its own, so the
        // watches on them hold. No file is written: the answers are built in.
        let tx = app.workers.actions.clone();
        crate::workers::start("app", move || { let mut task = crate::state::progress::Work::new("Making the user folder").passing().start(&tx); match crate::user::create_missing() {
            Ok(true) => {
                let _ = tx.send(Action::UserFoldersMade);
            }
            Ok(false) => {}
            Err(err) => {
                task.fail(err);
            }
        } });


        // Arguments beat the session: asking for something specific should not
        // also drag along whatever happened to be open last time. The window
        // was still *built* with the size the session remembered — that is a
        // fact about the window, not about what was open in it, and `main` has
        // already used it.
        // The size and place the window was built with, whether or not the
        // rest of the session is wanted: it is already on the screen, and a
        // window that starts maximized is never asked what it un-maximizes to,
        // so the remembered shape has to be in hand before the first exit.
        if let Some(geometry) = session.as_ref().map(|s| s.geometry) {
            let first = app.state.windows()[0].id;
            app.state
                .apply(Action::WindowGeometry(first, geometry), &app.workers);
        }
        #[cfg(target_os = "macos")]
        {
            on_macos::take_files(app.workers.actions.clone());
            on_macos::take_quit(app.workers.actions.clone());
            on_macos::read_replacements(app.workers.actions.clone());
            crate::workers::os::macos::have_edit_menu();
        }
        let wanted = launch.is_bare();
        if !wanted && let Some(session) = session.take() {
            app.state.restore_unsaved(session, &app.workers);
        }

        if let Some(session) = session {
            // Nothing was open at all — not even an unsaved buffer, which is
            // something that was open and has no file to be listed under.
            let empty = session.tabs.is_empty();
            app.state
                .apply(Action::RestoreSession(Box::new(session)), &app.workers);
            if empty {
                app.state.open_blank();
            }
            return app;
        }

        // The folders to show, in the order they are put up. Every folder
        // named on the command line, not just the first: `murci a b` is
        // two projects to work in, and taking one and dropping the other is
        // the sort of silence that looks like the editor losing an argument.
        //
        // With no folder named, the working directory — a shell in a project
        // is a project, and a bare `murci foo.rs` should still land
        // somewhere the file tree and the language server can use. It goes in
        // even when the file is not under it: what the folder holds is a fact
        // about the launch, and a root the user can close in one click is a
        // better answer than a guess at the file's parent that they cannot
        // see.
        //
        // `$HOME` and `/` are refused, because they are not a cwd anybody
        // chose: a desktop entry, a file manager or a login shell launches us
        // from there, and putting either on the sidebar lists the whole of
        // somebody's home and offers it to the next search. Nothing worth
        // showing means no root, and the file opens under no folder — which
        // is honest.
        let named: Vec<std::path::PathBuf> = launch.folders().map(std::path::Path::to_path_buf).collect();
        let roots: Vec<std::path::PathBuf> = match named.is_empty() {
            true => crate::launch::folder()
                .filter(|dir| crate::state::worth_showing(dir) && !is_where_programs_are(dir))
                .map(|dir| crate::disk::real(dir).unwrap_or_else(|_| dir.to_path_buf()))
                .into_iter()
                .collect(),
            false => named,
        };
        // Backwards, because a root is added at the *top*: put the last one up
        // first and the sidebar reads in the order they were typed.
        for path in roots.into_iter().rev() {
            app.state.apply(Action::ShowTreeRoot { path, window: None, reveal: None }, &app.workers);
        }

        for named in launch.files() {
            app.state.open_named(named, &app.workers);
        }
        match launch.text {
            Some(text) => app.state.apply(Action::RestoreBuffer { path: None, text, disk: None }, &app.workers),
            None if launch.named.iter().all(|named| named.what == crate::launch::What::Folder) => app.state.open_blank(),
            None => {}
        }

        app
    }
}

/// Whether a folder is only where a program was started from by its icon: the
/// one it is in, or on Windows the system's own.
fn is_where_programs_are(dir: &std::path::Path) -> bool {
    let system = std::env::var_os("SystemRoot").map(std::path::PathBuf::from);
    let dir = crate::disk::real(dir).unwrap_or_else(|_| dir.to_path_buf());
    std::env::current_exe().and_then(|exe| crate::disk::real(&exe)).is_ok_and(|exe| exe.parent() == Some(&dir))
        || system.and_then(|system| crate::disk::real(&system).ok()).is_some_and(|system| dir.starts_with(system))
}

/// A session with what the compositor calls this set of windows, which is the
/// window layer's to say and nothing `AppState` knows.
fn named(session: Session) -> Session {
    Session {
        #[cfg(target_os = "linux")]
        wayland_session: winit::platform::wayland::session_id(),
        ..session
    }
}

/// One command-line argument, as a path.
///
/// A file manager launching us through the desktop entry does not always hand
/// over a path: KDE hands the `Open With` menu a `file://` URI, percent-escaped
/// and all, and an argument we cannot read is an argument we drop — which looks
/// from the outside like the editor opening the folder and losing the file.
pub fn path_arg(arg: &str) -> std::path::PathBuf {
    let Some(rest) = arg.strip_prefix("file://") else {
        return std::path::PathBuf::from(arg);
    };
    // `file:///x` and `file://localhost/x` are the same file. Any other
    // authority names a machine that is not this one, so it stays as it came
    // and fails the `exists` test like any other argument we cannot open.
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return std::path::PathBuf::from(arg);
    }
    crate::state::paths::of_uri(arg).unwrap_or_else(|| std::path::PathBuf::from(arg))
}


/// What a window calls itself: what it is showing, and the folder it is in.
/// Every window says what *it* holds, or two of them are the same row in the
/// task switcher.
fn window_title(state: &AppState, id: WindowId) -> String {
    let Some(win) = state.win_by(id) else {
        return crate::state::window::NAME.to_string();
    };
    // The settings window says what it is: it has no tabs to be named after
    // and no folder it is working in, and a second window called `murci` in
    // the task switcher is a window you have to click to identify.
    if win.settings.is_some() {
        return format!("Settings — {}", crate::state::window::NAME);
    }
    // What the tab calls itself, not what its document is called: an untitled
    // buffer has a name too, and a window showing one that said only the
    // folder's name would be the folder's window.
    let tab = win.active_tab.and_then(|index| win.tabs.get(index));
    let shown = tab.map_or_else(Default::default, |tab| crate::state::window::Shown {
        name: Some(tab.content.title(&crate::ui::Ctx { state, tab: Some(tab.id), is_active_tab: false })),
        path: state.doc_of(tab.id).and_then(|doc| doc.path.as_deref()).map(|path| path.display().to_string()),
    });
    win.title(&state.settings().window_title, shown)
}

/// The name of the desktop entry, which every window says it belongs to.
pub const APP_ID: &str = "murci";
/// Where our `egui-winit` leaves why a text was not copied.
pub const NOT_COPIED: &str = "murci_not_copied";

/// How big the settings window opens, in logical pixels. Smaller than a window
/// you work in on purpose: it is a page about the editor, read next to the
/// editor, not a second place to put a file.
const SETTINGS_SIZE: [f32; 2] = [880.0, 640.0];

/// Where a window of that size sits in the middle of the screen.
///
/// Asked of the monitor the parent window is on, and remembered against the
/// window it is for: the builder is rebuilt every frame, so this has to be the
/// same answer every time or the window would be dragged back to the middle
/// under the user's hand. `None` where the platform does not say how big the
/// screen is, and then the window manager places it.
fn centered(ctx: &egui::Context, id: WindowId, size: [f32; 2]) -> Option<[f32; 2]> {
    let key = egui::Id::unique(("centered", id.0));
    if let Some(at) = ctx.data(|d| d.get_temp::<[f32; 2]>(key)) {
        return Some(at);
    }
    // In points, like everything egui lays out and what a builder is given.
    let monitor = ctx.input(|i| i.viewport().monitor_size)?;
    if monitor.x < size[0] || monitor.y < size[1] {
        return None;
    }
    let at = [
        ((monitor.x - size[0]) * 0.5).round(),
        ((monitor.y - size[1]) * 0.5).round(),
    ];
    ctx.data_mut(|d| d.insert_temp(key, at));
    Some(at)
}

/// A kept rectangle, in logical pixels, in the points egui makes a window from.
fn in_points(kept: Geometry, zoom: f32) -> Geometry {
    Geometry { x: kept.x / zoom, y: kept.y / zoom, w: kept.w / zoom, h: kept.h / zoom, ..kept }
}

/// Where a window is made, in points. Worked out once: a builder that changed
/// with the zoom would shove back a window that has been moved since.
fn made_at(ctx: &egui::Context, id: WindowId, kept: Geometry) -> Geometry {
    let zoom = ctx.zoom_factor();
    ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(egui::Id::unique(("made at", id.0)), || in_points(kept, zoom)))
}

/// What a menu asks of the clipboard, on its way to the window it was asked in.
/// eframe answers the root alone: a request made for another window is never read.
#[derive(Default)]
struct Handed {
    events: Vec<(WindowId, egui::Event)>,
    /// Who waits for the root to be told what is on the clipboard, and for how
    /// many frames more: with nothing on it, nothing is told.
    paste_for: Option<(WindowId, u8)>,
}

/// The request is read when a frame is painted, and answered in the one after.
const FRAMES_TO_PASTE: u8 = 4;

impl Handed {
    fn ask(&mut self, ctx: &egui::Context, op: ClipOp, window: WindowId) {
        match op {
            ClipOp::Cut => self.events.push((window, egui::Event::Cut)),
            ClipOp::Copy => self.events.push((window, egui::Event::Copy)),
            ClipOp::Paste => {
                self.paste_for = Some((window, FRAMES_TO_PASTE));
                let to_root = |command| ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, command);
                to_root(egui::ViewportCommand::RequestPaste);
                // It may be minimized, and is asked nothing unless it is painted.
                to_root(egui::ViewportCommand::RequestPaintWhileHidden);
            }
        }
    }

    /// What the root was told of the clipboard for another window.
    fn come(&mut self, ctx: &egui::Context, root: WindowId) {
        let Some((window, frames)) = self.paste_for else { return };
        let is_paste = |event: &egui::Event| matches!(event, egui::Event::Paste(_) | egui::Event::PasteImage(_));
        if window == root {
            self.paste_for = None;
            return;
        }
        let told = ctx.input_mut(|i| i.events.iter().position(is_paste).map(|at| i.events.remove(at)));
        self.paste_for = match told {
            Some(event) => {
                self.events.push((window, event));
                None
            }
            None => frames.checked_sub(1).map(|left| (window, left)),
        };
        if self.paste_for.is_some() {
            ctx.request_repaint();
        }
    }

    fn give(&mut self, ctx: &egui::Context, window: WindowId) {
        let events: Vec<_> = self.events.extract_if(.., |(to, _)| *to == window).map(|(_, event)| event).collect();
        if !events.is_empty() {
            ctx.input_mut(|i| i.events.extend(events));
        }
    }
}

/// Which viewport a window is. One of them is drawn in the window the platform
/// gave us, which is always `ROOT`; the rest are keyed by their id. Which one
/// that is can change — see `AppState::close_window`.
fn viewport_of(state: &AppState, id: WindowId) -> egui::ViewportId {
    match state.root_window() == id {
        true => egui::ViewportId::ROOT,
        false => egui::ViewportId::from_hash_of(id.0),
    }
}

/// Say so when this window has the pointer and a drop — a tab, or rows out of
/// another window's tree — is looking for one. It is the window's own pointer position against its own rect — nothing
/// here is in screen coordinates, which a window is not always told anyway.
fn claim_drop(ctx: &egui::Context, state: &mut AppState, workers: &Workers, id: WindowId) {
    if !state.dropped_waiting() {
        return;
    }
    let over = ctx
        .input(|i| i.pointer.latest_pos())
        .is_some_and(|at| ctx.viewport_rect().contains(at));
    if over {
        state.apply(Action::TakeDropped(id), workers);
    }
}

/// Preferences and unsaved work, written down once they stop changing.
fn write_what_paused(ctx: &egui::Context, state: &mut AppState, workers: &Workers) {
        // Still moving? Come back when the write would be due, or a zoom that
        // ends the frame it started in is never written at all.
        if let Some(left) = state.sync_settings(workers) {
            ctx.request_repaint_after(left);
        }
        // Work that is nowhere but in memory, written down as it pauses.
        match state.journal_due() {
            Ok(session) => {
                let tx = workers.actions.clone();
                let session = named(*session);
                crate::workers::start("app", move || { let mut task = crate::state::progress::Work::new("Saving the session").passing().start(&tx);
                    let written = session.journal();
                    if let Err(err) = &written {
                        task.fail(format!("session: {err}"));
                    }
                    let _ = tx.send(Action::Journaled(written));
                });
            }
            Err(Some(left)) => ctx.request_repaint_after(left),
            Err(None) => {}
        }
}

/// Dress egui's own frames — menus, tooltips, the shadow under a popup — in
/// the editor's colours.
///
/// Only when they changed, which after the first frame is only when a file was
/// re-read. Everything the editor paints itself already reads `state.theme()`;
/// this is for the parts egui draws.
fn dress(ctx: &egui::Context, state: &AppState, applied: &mut (u64, u64, bool)) {
    // Keyed on the scheme's revision and on the theme's: a scheme put on moves
    // the first, and `theme.json` or `colors.json` read, or a colour picked in
    // the settings window, moves the second. Numbers, so this costs a comparison per window per frame rather
    // than a palette copied to compare.
    let now = state.style_key();
    if *applied == now {
        return;
    }
    *applied = now;
    state.theme().apply(ctx, state.follows_system());
}

/// What the keyboard's modifiers are in the pass about to be drawn.
///
/// A few commands mean a second thing while one is held — Shift on "copy
/// relative path" copies the whole path — and they are reached from a menu,
/// from the palette and from a chord alike, so the answer cannot be read off
/// the widget that was clicked. Set here, before anything is drawn, so a
/// command resolved during the pass or in the actions it returns sees the
/// input that pass was laid out from.
///
/// Only when it changed: an action a frame is one thing, an action a frame
/// that assigns what is already there is another.
fn modifiers(ctx: &egui::Context, state: &mut AppState, workers: &Workers) {
    let now = ctx.input(|i| i.modifiers);
    if state.modifiers() != now {
        state.apply(Action::SetModifiers(now), workers);
    }
}

/// Size egui's own text styles from this window's `ui_font_size`, so the parts
/// egui lays out for us — a menu row, a button's caption, the text in a
/// `TextEdit` — come out the same size as the parts the editor draws itself.
///
/// egui ships fixed point sizes for these (12.5 for body and buttons, 9 for
/// small), which meant the chrome had a size of its own that nothing in the
/// theme could reach: a menu row was 12.5 points whatever `theme.json` said.
/// There is only one size in the chrome now, and `zoom` is what moves it — see
/// `Metrics::ui_font_size`.
///
/// Only when it changed, which after the first frame is only when `theme.json`
/// was re-read or the zoom moved.
fn text_sizes(ctx: &egui::Context, state: &AppState, applied: &mut f32) {
    let size = state.ui_font_size();
    if *applied == size {
        return;
    }
    *applied = size;
    // Both of egui's styles: it keeps one per light/dark theme, and the sizes
    // in them are not a colour question — a window that switched scheme would
    // otherwise pick up the sizes it was born with.
    ctx.all_styles_mut(|style| {
        for (text_style, font) in style.text_styles.iter_mut() {
            font.size = match text_style {
                // Its one job is to be quieter than the rest, and egui's own
                // ratio for that (9 against 12.5) is the one to keep.
                egui::TextStyle::Small => size * 0.72,
                // A heading in the chrome is a section label, not a title page.
                egui::TextStyle::Heading => size * 1.25,
                _ => size,
            };
        }
    });
}

/// Make every list, menu and panel scroll the way this window's editors do.
///
/// egui smooths a mouse wheel by design: one notch is spread over the next
/// several frames, which is why the palette and the menus glided while the
/// editor moved by whole rows the instant the notch arrived. There is no
/// option for it, but the delta the scroll areas read is a public field, so
/// with smooth scrolling off it is overwritten with what the events of this
/// frame actually carried — the whole notch, at once, and egui's leftovers
/// dropped on the frames after it.
///
/// Bounded by the wheel events of one frame, which is at most a handful.
fn scrolling(ctx: &egui::Context, state: &AppState) {
    if state.settings().smooth_scrolling {
        return;
    }
    let per_line = ctx.options(|o| o.input_options.line_scroll_speed);
    let page = ctx.input(|i| i.viewport_rect().height());
    ctx.input_mut(|i| {
        let mut delta = egui::Vec2::ZERO;
        for event in &i.events {
            let egui::Event::MouseWheel { unit, delta: d, modifiers, .. } = event else {
                continue;
            };
            let mut d = match unit {
                egui::MouseWheelUnit::Point => *d,
                egui::MouseWheelUnit::Line => *d * per_line,
                egui::MouseWheelUnit::Page => *d * page,
            };
            // The same two modifiers egui reads: shift is sideways, alt is
            // downwards, whatever the wheel itself reported.
            if modifiers.shift {
                d = egui::vec2(d.x + d.y, 0.0);
            } else if modifiers.alt {
                d = egui::vec2(0.0, d.x + d.y);
            }
            delta += d;
        }
        i.smooth_scroll_delta = delta;
    });
}

/// Take the pointer off the screen while the user is typing, and put it back
/// the moment they move it.
///
/// The pointer is left wherever it was last used, which while typing is
/// generally over the words being written; an arrow parked on the line being
/// read is in the one place the eye already is. `pointer_hide_ms` is how long
/// it stays away once the keys stop — the pointer *moving* brings it back at
/// once, whatever that number says, because a pointer being moved is somebody
/// looking for it.
///
/// Called after the window is drawn, on purpose: the cursor a widget asks for
/// is the last one asked for in the frame, and the editor asks for a text
/// cursor while the pointer is over it. Nothing is kept per window in
/// `AppState` for this — the one timestamp lives in egui's own memory, keyed by
/// the viewport, so a keystroke in one window does not blank the pointer in
/// another. It reads the events of this frame, which is a handful.
fn pointer(ctx: &egui::Context, state: &AppState) {
    let hold = state.settings().pointer_hide_ms;
    let key = egui::Id::unique(("pointer-hidden-since", ctx.viewport_id()));
    if hold == 0 {
        ctx.data_mut(|d| d.remove::<f64>(key));
        return;
    }
    let (typed, moved) = ctx.input(|i| {
        let mut typed = false;
        let mut moved = false;
        // What arrived, not what is left: the keymap consumes every key it
        // binds, Backspace and the arrows included, before this runs.
        for event in &i.raw.events {
            match event {
                egui::Event::Text(_) | egui::Event::Ime(_) => typed = true,
                // A key going down, not coming up: a chord released after the
                // pointer was moved back would otherwise hide it again.
                egui::Event::Key { pressed: true, .. } => typed = true,
                egui::Event::PointerMoved(_)
                | egui::Event::PointerButton { .. }
                | egui::Event::MouseWheel { .. } => moved = true,
                _ => {}
            }
        }
        (typed, moved)
    });
    let now = ctx.input(|i| i.time);
    let since: Option<f64> = match (moved, typed) {
        (true, _) => None,
        (false, true) => Some(now),
        (false, false) => ctx.data(|d| d.get_temp(key)),
    };
    let hold = hold as f64 / 1000.0;
    match since.filter(|at| now - at < hold) {
        Some(at) => {
            ctx.data_mut(|d| d.insert_temp(key, at));
            ctx.set_cursor_icon(egui::CursorIcon::None);
            // Nothing else is due to happen when the delay runs out, so ask
            // for the frame that puts the pointer back.
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(hold - (now - at)));
        }
        None => ctx.data_mut(|d| d.remove::<f64>(key)),
    }
}

/// The root's title, pushed only when it changes: setting one is a round trip to
/// the window manager. The other windows carry theirs in the builder they are
/// shown with, which eframe compares every frame and sends when it moved.
fn title(ctx: &egui::Context, state: &AppState, id: WindowId) {
    let title = window_title(state, id);
    let key = egui::Id::unique(("window-title", id.0));
    // A hash of what was sent, so a still frame does not copy the last title out.
    let hash = {
        use std::hash::{Hash, Hasher};
        let mut hasher = rustc_hash::FxHasher::default();
        title.hash(&mut hasher);
        hasher.finish()
    };
    if ctx.data(|d| d.get_temp::<u64>(key)) != Some(hash) {
        ctx.data_mut(|d| d.insert_temp(key, hash));
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Title(title));
    }
}

/// Say which windows there are, by the system's names for them, when that
/// changed. A Mac and Wayland have none, and are never asked.
fn follow(ctx: &egui::Context, state: &AppState, workers: &Workers, followed: &mut Vec<(WindowId, u64)>) {
    let native = |id| ctx.data(|d| d.get_temp::<u64>(crate::workers::desktops::native_id(viewport_of(state, id))));
    let now = || state.windows().iter().filter_map(|win| Some((win, native(win.id)?)));
    if now().map(|(win, native)| (win.id, native)).eq(followed.iter().copied()) {
        return;
    }
    *followed = now().map(|(win, native)| (win.id, native)).collect();
    let held = |(win, native): (&crate::state::window::Window, u64)| crate::workers::desktops::Held { window: win.id, native, to: win.geometry.desktop };
    workers.desktops.follow(now().map(held).collect());
}

/// Move a window that came back on a screen that is gone: a Mac does it by
/// itself only for a window with its own title bar.
#[cfg(target_os = "macos")]
fn bring_into_sight(ctx: &egui::Context, viewport: egui::ViewportId) {
    let is_lost = ctx.input_for(viewport, |i| {
        let on = i.viewport();
        on.outer_rect.is_some() && on.monitor_size.is_none() && !on.minimized.unwrap_or(false)
    });
    if is_lost {
        // Under the menu bar of the first screen.
        ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::OuterPosition(egui::pos2(40.0, 40.0)));
    }
}

/// What is left to do for a window to be where it was kept, and as big. It was
/// asked for in the pixels of the main screen, and may have been on one of
/// another scale. `outer` and `inner` are in real pixels.
#[cfg(any(windows, test))]
fn towards(kept: Geometry, outer: egui::Pos2, inner: egui::Vec2, scale: f32, zoom: f32) -> Option<egui::ViewportCommand> {
    // A window is only ever on a whole pixel.
    let is_off = |a: egui::Vec2, b: egui::Vec2| (a - b).abs().max_elem() > 1.5;
    let at = egui::Pos2::from(kept.pos()?).to_vec2() * kept.scale;
    if is_off(at, outer.to_vec2()) {
        return Some(egui::ViewportCommand::OuterPosition((at / (scale * zoom)).to_pos2()));
    }
    let size = egui::Vec2::from(kept.size()?);
    is_off(size * scale, inner).then(|| egui::ViewportCommand::InnerSize(size / zoom))
}

/// How many frames a new window has to get where it was.
#[cfg(windows)]
const FRAMES_TO_SETTLE: u8 = 20;

/// Bring a window that has just been made to where it was kept. True while it is
/// on its way, when where it is says nothing.
#[cfg(windows)]
fn settle(ctx: &egui::Context, id: WindowId, kept: Geometry) -> bool {
    let key = egui::Id::unique(("settling", id.0));
    let (kept, left) = ctx.data_mut(|d| *d.get_temp_mut_or_insert_with(key, || (kept, FRAMES_TO_SETTLE)));
    let can = kept.scale > 0.0 && !kept.maximized && kept.pos().is_some_and(|[x, y]| on_windows::is_on_a_screen(x * kept.scale, y * kept.scale));
    if left == 0 || !can {
        ctx.data_mut(|d| d.insert_temp(key, (kept, 0u8)));
        return false;
    }
    let (outer, inner, scale) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect, i.viewport().native_pixels_per_point));
    let (Some(outer), Some(inner), Some(scale)) = (outer, inner, scale) else { return true };
    let zoom = ctx.zoom_factor();
    let step = towards(kept, (outer.min.to_vec2() * scale * zoom).to_pos2(), inner.size() * scale * zoom, scale, zoom);
    let left = if step.is_some() { left - 1 } else { 0 };
    ctx.data_mut(|d| d.insert_temp(key, (kept, left)));
    if let Some(step) = step {
        ctx.send_viewport_cmd(step);
        ctx.request_repaint();
    }
    left > 0
}

/// Read where this window is and how big, and say so when it moved.
///
/// Every frame, because there is no event for "the user finished dragging the
/// window" and the editor has to know the answer at exit — when there is no
/// window left to ask. It costs one comparison on a still frame: the action is
/// pushed only when the rectangle is not the one the state already holds, so
/// nothing repaints because a window sat where it was.
///
/// The size recorded is the *restored* one. While the window is maximized or
/// filling the screen its rectangle is the screen's, and writing that down
/// would be a window that un-maximizes to the size of the screen next start —
/// so those two only move the flag, and the shape the user made is left where
/// it was.
///
/// Wayland reports neither rectangle (it tells no client where it is), so
/// there this leaves the geometry at whatever the session brought back and the
/// compositor places the window as it sees fit.
fn geometry(ctx: &egui::Context, state: &mut AppState, workers: &Workers, id: WindowId) {
    // Windows says of a minimized one that it is far off every screen.
    if ctx.input(|i| i.viewport().minimized).unwrap_or(false) {
        return;
    }
    let (outer, inner, maximized, fullscreen, screen) = ctx.input(|i| {
        let vp = i.viewport();
        (
            vp.outer_rect,
            vp.inner_rect,
            vp.maximized.unwrap_or(false),
            vp.fullscreen.unwrap_or(false),
            i.viewport_rect(),
        )
    });
    // While this window is being put back into the shape it had before it was
    // promoted into the root viewport, what the window manager reports is the
    // shape it is being taken *out* of — the closed window's. Reading that back
    // would be the editor writing down the very rectangle it is in the middle
    // of undoing.
    if state.should_place.is_some_and(|place| place.window == id) {
        return;
    }
    let Some(win) = state.win_by(id) else { return };
    #[cfg(windows)]
    if settle(ctx, id, win.placed.unwrap_or(win.geometry)) {
        return;
    }
    let mut geometry = win.geometry;
    geometry.maximized = maximized;
    if !maximized && !fullscreen {
        // The position is the *outer* rectangle's, which is where the window
        // manager put the frame; the size is the *inner* one, which is what a
        // builder is given. Asking for the outer size back would grow the
        // window by its decorations on every restart. Both are told in points,
        // and kept in logical pixels: the zoom is the whole of the difference.
        let zoom = ctx.zoom_factor();
        if cfg!(windows) {
            geometry.scale = ctx.input(|i| i.viewport().native_pixels_per_point).unwrap_or_default();
        }
        if let Some(outer) = outer {
            geometry.x = outer.min.x * zoom;
            geometry.y = outer.min.y * zoom;
        }
        match inner {
            Some(inner) => {
                geometry.w = inner.width() * zoom;
                geometry.h = inner.height() * zoom;
            }
            // Wayland tells no client where its window is, and `inner_rect` is
            // built out of a position — so the *size*, which is never in
            // doubt there, was being thrown away with the position it could
            // not be paired with, and every window came back the size the
            // program was compiled with. It is what egui just laid this window
            // out in.
            None => {
                let size = screen.size() * zoom;
                if size.x >= 1.0 && size.y >= 1.0 {
                    geometry.w = size.x;
                    geometry.h = size.y;
                }
            }
        }
    }
    if geometry != win.geometry {
        state.apply(Action::WindowGeometry(id, geometry), workers);
    }
}

impl eframe::App for App {
    /// Before each frame, and in place of one while nothing of the window shows.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if on_windows::is_ending() {
            self.write_everything();
        }
        if ctx.input(|i| i.viewport().visible()) != Some(false) {
            return;
        }
        write_what_paused(ctx, &mut self.state, &self.workers);
        // A file handed over or a quit would wait there until the window is back.
        if !self.inbox.is_empty() || self.state.should_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            ctx.request_repaint();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        #[cfg(target_os = "macos")]
        ui::tabbar::say_let_go(&ctx, on_macos::is_let_go());
        let App {
            state,
            workers,
            inbox,
            applied_zoom,
            applied_fonts,
            applied_scheme,
            applied_icon,
            applied_ui_font,
            handed,
            wayland,
            followed,
            away,
            #[cfg(target_os = "linux")]
            compositor_drag,
            #[cfg(target_os = "linux")]
            is_listening,
            #[cfg(any(windows, target_os = "macos"))]
            looked_after,
        } = self;
        let wayland = *wayland;

        // 1. Worker replies. Bounded per frame so a flood of diagnostics can
        //    never stretch a frame; the rest waits one more frame. The focused
        //    window is still whatever the end of the last frame set, so a reply
        //    with no window of its own lands where the user is looking.
        let mut drained = 0;
        while let Ok(action) = inbox.try_recv() {
            state.apply(action, workers);
            drained += 1;
            if drained >= 256 {
                ctx.request_repaint();
                break;
            }
        }

        // Which look to wear, before anything is dressed in one.
        #[cfg(target_os = "linux")]
        if (state.follows_system() || wayland) && !*is_listening {
            *is_listening = true;
            crate::workers::appearance::follow(workers.actions.clone(), wayland);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let is_light = ctx.system_theme().map(|theme| theme == egui::Theme::Light);
            if state.system_is_light() != is_light {
                state.apply(Action::SystemAppearance(is_light), workers);
            }
        }
        state.sync_appearance();

        // 1b. Whatever those replies moved, the folds move with: a fold is
        //     stored as offsets an edit shifts, and the line numbers the screen
        //     counts in are derived from them. Here, once, after everything has
        //     been applied and before anything is drawn — so the rows a widget
        //     lays out are never a version behind the text they are of.
        state.sync_folds();

        // 2. Render, one window at a time. Each is named before its pass, so
        //    `state.win()` is the window being drawn and the actions it returns
        //    are applied to it — and `state` is borrowed immutably for the
        //    whole of each pass, which is what makes it impossible for a widget
        //    to mutate mid-frame.
        let windows: Vec<WindowId> = state.windows().iter().map(|w| w.id).collect();
        let mut dirty = false;
        let mut focused = None;

        // The window the platform's own window is showing. Ordinarily the one
        // the editor started as, and after that one has been closed whichever
        // window took it over: the root cannot be hidden or closed while the
        // process lives, so it always draws one of them.
        let root = state.root_window();
        state.apply(Action::FocusWindow(root), workers);
        dress(&ctx, state, applied_scheme);
        text_sizes(&ctx, state, applied_ui_font);
        scrolling(&ctx, state);
        modifiers(&ctx, state, workers);
        state.sync_tree_rows();
        state.sync_tab_labels();
        handed.come(&ctx, root);
        handed.give(&ctx, root);
        let mut actions = ui::render(state, ui);
        // The window manager's close button on the root. It closes that
        // *window*, like every other close button — not the editor — unless it
        // is the only window left, which `close_window` is the judge of. eframe
        // would otherwise take a close request on the root as "quit", so it is
        // withdrawn here and the editor decides.
        // Not while the editor is on its way out: quitting *is* the root
        // being closed, and taking that for the close button would withdraw
        // the request and leave the process running with a window fewer.
        if ctx.input(|i| i.viewport().close_requested()) && !state.should_quit {
            // Withdrawn even for the only window: there may be a question to
            // ask first, and quitting closes the root itself.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            actions.push(Action::CloseWindow(root));
        }
        dirty |= !actions.is_empty();
        for action in actions {
            state.apply(action, workers);
        }
        if ctx.input(|i| i.viewport().focused).unwrap_or(false) {
            focused = Some(root);
        }
        claim_drop(&ctx, state, workers, root);
        pointer(&ctx, state);
        title(&ctx, state, root);
        // The other windows are told by the builder they are made from.
        let icon = state.app_icon();
        if !std::sync::Arc::ptr_eq(&icon, applied_icon) {
            *applied_icon = icon.clone();
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Icon(Some(icon)));
        }
        geometry(&ctx, state, workers, root);

        // The rest are viewports of this one — real OS windows that share every
        // document, which is the only arrangement in which a file can be open
        // in two of them and still be one rope. Immediate rather than deferred
        // because the closure edits the state it draws: a deferred one would
        // have to own its copy, and a copy is the thing we are avoiding.
        for &id in windows.iter().filter(|&&id| id != root) {
            let viewport = egui::ViewportId::from_hash_of(id.0);
            // Where a session says this window was, or the size a new one
            // opens at. `placed` never changes once the window exists — this
            // builder is rebuilt every frame, and a position in it that
            // followed the window would shove it back the moment it was
            // dragged, while one that changed to where it *is* would be a
            // command sent every frame of the drag.
            let placed = state.win_by(id).and_then(|win| win.placed).map(|kept| made_at(&ctx, id, kept));
            let dropped = state.win_by(id).is_some_and(|win| win.dropped);
            // The settings window is not a place you work in, so it does not
            // open at the size one does: it is a page to read down, and it
            // comes up in the middle of the screen where a thing you asked for
            // belongs — worked out once, from the monitor the parent window is
            // on, and kept, because a position recomputed every frame would
            // shove the window back the moment it was dragged.
            let settings = state.win_by(id).is_some_and(|win| win.settings.is_some());
            let size = match settings {
                true => SETTINGS_SIZE,
                false => [1100.0, 760.0],
            };
            let mut builder = egui::ViewportBuilder::default()
                .with_inner_size(placed.and_then(|g| g.size()).unwrap_or(size))
                .with_maximized(placed.is_some_and(|g| g.maximized))
                .with_min_inner_size(match settings {
                    true => [520.0, 380.0],
                    false => [700.0, 420.0],
                })
                .with_title(window_title(state, id))
                // What the desktop knows the first one by, for its icon and
                // its place in the task bar.
                .with_app_id(APP_ID)
                // Whatever the first window wears, so a second one is the same
                // program rather than a differently-shaped one — and a window
                // is built with its decorations, so this is not a preference a
                // window can change for itself anyway.
                .with_icon(state.app_icon());
            builder = framed(builder, state.settings());
            if let Some(pos) = placed
                .filter(|_| !dropped)
                .and_then(|g| g.pos())
                .or_else(|| settings.then(|| centered(&ctx, id, size)).flatten())
            {
                builder = builder.with_position(pos);
            }
            // What the compositor is to call this window, before the frame
            // that makes it: a window is created inside the call below, and on
            // Wayland the only moment its place can be asked for is before it
            // is first committed. Set every frame rather than once, because
            // which window is about to be made is exactly what this says and
            // the answer is only used when there is one to make.
            #[cfg(target_os = "linux")]
            winit::platform::wayland::set_toplevel_name(Some(id.session_name()), dropped);
            ctx.show_viewport_immediate(viewport, builder, |ctx, _class| {
                state.apply(Action::FocusWindow(id), workers);
                dress(ctx, state, applied_scheme);
                text_sizes(ctx, state, applied_ui_font);
                scrolling(ctx, state);
                modifiers(ctx, state, workers);
                state.sync_tree_rows();
                state.sync_tab_labels();
                handed.give(ctx, id);
                let mut actions = Vec::new();
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(state.theme().bg))
                    .show(ctx, |ui| actions = ui::render(state, ui));
                // The window manager's close button. The window goes; the
                // documents in it survive as long as another window shows them.
                if ctx.input(|i| i.viewport().close_requested()) && !state.should_quit {
                    actions.push(Action::CloseWindow(id));
                }
                if ctx.input(|i| i.viewport().focused).unwrap_or(false) {
                    focused = Some(id);
                }
                dirty |= !actions.is_empty();
                for action in actions {
                    state.apply(action, workers);
                }
                claim_drop(ctx, state, workers, id);
                pointer(ctx, state);
                geometry(ctx, state, workers, id);
            });
        }

        follow(&ctx, state, workers, followed);
        #[cfg(target_os = "macos")]
        if *looked_after != windows {
            for id in windows.iter().filter(|id| !looked_after.contains(id)) {
                bring_into_sight(&ctx, viewport_of(state, *id));
            }
            on_macos::say_what_colors_are();
            *looked_after = windows.clone();
        }

        #[cfg(windows)]
        if *looked_after != windows && state.should_place.is_none() {
            on_windows::look_after(&ctx);
            *looked_after = windows.clone();
        }

        // And whatever the pointer carried off the edge of a window, in a
        // window of its own that follows it: recorded by the window it came out
        // of, a moment ago, while that window was being drawn. It is shown from
        // here rather than from in there because it is not a window of the
        // editor's — it is over the desktop, over other programs, over our own
        // other windows — and because a viewport shown from inside another
        // immediate one would be a child of it, closing when it does.
        // On Wayland it cannot be shown that way, and `ghost` hands it back
        // rather than dropping it: there the compositor carries the picture.
        // On Windows only a drag for another program is the desktop's.
        #[cfg(windows)]
        let is_for_another = |ghost: &ui::Ghost| !handed_files(state, ghost).is_empty();
        #[cfg(target_os = "macos")]
        let is_for_another = |ghost: &ui::Ghost| !handed_files(state, ghost).is_empty();
        #[cfg(target_os = "linux")]
        let is_for_another = |_: &ui::Ghost| false;
        #[cfg(windows)]
        let is_for_another = |ghost: &ui::Ghost| is_for_another(ghost) || torn_off(&ctx, state, ghost).is_some();
        if let Some(ghost) = ui::ghost(&ctx, is_for_another) {
            #[cfg(target_os = "linux")]
            hand_to_compositor(&ctx, state, workers, compositor_drag, ghost);
            #[cfg(windows)]
            hand_to_windows(&ctx, state, workers, ghost);
            #[cfg(target_os = "macos")]
            hand_to_a_mac(&ctx, state, workers, ghost);
        }
        #[cfg(target_os = "linux")]
        compositor_drag_ended(&ctx, state, workers, compositor_drag);

        // A tab let go of outside its window is still looking for one. Keep
        // the windows painting until it finds one — the pointer arriving in
        // another window is an event that window has to be drawn to notice —
        // and when none of them has it, the drop was onto the desktop.
        // And a tab still in the air is a tab the other windows have to be
        // drawn to light up for. They are drawn in one pass, in order, so the
        // window carrying it may well be drawn *after* the one that has to
        // react — which would otherwise be a frame behind, and no frame at all
        // once the pointer stops moving.
        if state.carrying().is_some() {
            ctx.request_repaint();
        }

        // A drop the compositor is still carrying has not been given up on,
        // however long it takes: `DROP_WAIT` is a wait for a *window* to be
        // drawn and say it has the pointer, and out there the answer comes
        // from the display server when the button goes up, not from a clock.
        #[cfg(target_os = "linux")]
        let waiting_on_compositor = compositor_drag.is_some();
        #[cfg(not(target_os = "linux"))]
        let waiting_on_compositor = false;
        if state.dropped_gave_up() && !waiting_on_compositor {
            state.apply(Action::DropGaveUp { at_top: false }, workers);
        } else if state.dropped_waiting() {
            ctx.request_repaint();
        }

        // 3. Leave the focused window named, so the replies drained at the top
        //    of the next frame open their files where the user is working.
        match focused {
            Some(id) => {
                state.apply(Action::FocusWindow(id), workers);
                if let Some(since) = away.take() {
                    // Where commits are made, more often than here.
                    state.doubt_changes();
                    #[cfg(target_os = "macos")]
                    on_macos::read_replacements(workers.actions.clone());
                    ctx.request_repaint();
                    workers.fs.attend(true);
                    // A window is moved to another desktop from outside it.
                    #[cfg(windows)]
                    workers.desktops.look();
                    if since.elapsed() >= ELSEWHERE {
                        state.apply(Action::Returned, workers);
                    }
                }
                // Here, where the window that has the focus is known.
                if state.ask_about_disk(workers) {
                    ctx.request_repaint();
                }
            }
            None => {
                away.get_or_insert_with(|| {
                    workers.fs.attend(false);
                    std::time::Instant::now()
                });
            }
        }
        if dirty {
            ctx.request_repaint();
        }

        // The clipboard belongs to egui, so `apply` can only queue the work.
        // Cut/copy/paste requests come back as events the editor already
        // handles, which is why a menu entry needs no second code path.
        for job in state.clipboard.drain(..) {
            match job {
                ClipboardJob::Text(text) => ctx.copy_text(text),
                ClipboardJob::Request(op, window) => handed.ask(&ctx, op, window),
                ClipboardJob::SelectField(id) => ui::words::select_all_in(&ctx, id),
            }
            ctx.request_repaint();
        }

        // Another program may hold the clipboard, and then nothing is copied.
        if let Some(why) = ctx.data_mut(|data| data.remove_temp::<String>(egui::Id::unique(NOT_COPIED))) {
            crate::state::progress::Work::new("Copying").start(&workers.actions).fail(format!("Nothing was copied: {why}"));
        }

        // Preferences changed at runtime — a zoom chord, a word wrap toggle,
        // a scheme picked from the palette — belong in the file they came
        // from, and belong there *now*. Waiting for exit meant the state and
        // the file disagreed for the whole session, so anything that re-read
        // `settings.json` in between put the file's answer back over the
        // user's. See the sixth rule in AGENTS.md.
        write_what_paused(&ctx, state, workers);
        // A scheme asked for since the last frame, read off this thread.
        state.sync_scheme(workers);
        // And the user's syntaxes, if one of them changed.
        state.sync_syntaxes(workers);
        state.sync_icon(workers);
        // And what is on screen, for the colourer to put first, and what it
        // is to keep ready besides.
        state.sync_showing(workers);
        state.sync_doc_watches(workers);
        state.sync_changes(workers);
        state.sync_warm(workers);
        state.sync_outlines(workers);
        state.sync_goto(workers);

        // Zoom is the one piece of state egui owns rather than us; push it
        // across only when it actually moved (it rebuilds the font atlas).
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("takes-dropped-text"), state.settings().drag_text));
        if state.zoom() != *applied_zoom {
            *applied_zoom = state.zoom();
            ctx.set_zoom_factor(state.zoom());
        }

        // And the font, for exactly the same reason: naming one rebuilds the
        // glyph atlas, so it happens on the frame the *face* changed and not
        // on any of the frames after it.
        //
        // The face, not the setting: the bytes are read by the fs worker, so
        // what arrives here is an answer about a name rather than a name to go
        // and look up. Until one has arrived there is nothing to install and
        // the built-in font stands, which is also what a name nothing answers
        // to leaves in place.
        // A font found for a character nothing had is the same rebuild, and
        // the found ones go to the end of every chain whatever the face is.
        state.sync_font(workers);
        let found = state.glyph_fonts();
        if let Some((wanted, faces)) = state.font_faces()
            && (*wanted != applied_fonts.0 || found.len() != applied_fonts.1)
        {
            *applied_fonts = (wanted.clone(), found.len());
            ui::icon::install(&ctx, faces, found);
        }

        // Dragging blank tab bar moves the window: there is no title bar to
        // grab, so the bar is it, and only here can the window manager be told.
        if let Some(id) = state.should_drag.take() {
            ctx.send_viewport_cmd_to(viewport_of(state, id), egui::ViewportCommand::StartDrag);
        }

        // The one a tab became, while the button is still down: with it up, the
        // system would have the window follow the pointer until the next click.
        #[cfg(windows)]
        if let Some(id) = state.should_carry.take_if(|id| windows.contains(id))
            && on_windows::is_button_held()
        {
            ctx.send_viewport_cmd_to(viewport_of(state, id), egui::ViewportCommand::StartDrag);
            ctx.request_repaint();
        }

        // And the edges resize it, for the same reason: an undecorated window
        // has no frame of its own for the pointer to find.
        if let Some((id, direction)) = state.should_resize.take() {
            ctx.send_viewport_cmd_to(
                viewport_of(state, id),
                egui::ViewportCommand::BeginResize(direction),
            );
        }

        // Filling the screen is the window manager's to do; all the editor
        // can do is ask, and only from here.
        if let Some(id) = state.should_fullscreen.take() {
            let viewport = viewport_of(state, id);
            let now = ctx.input_for(viewport, |i| i.viewport().fullscreen).unwrap_or(false);
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Fullscreen(!now));
        }

        // The other two things a window's corner does. Minimizing is a command
        // with no state to it; maximizing is a *toggle*, and the state it is
        // toggling is the window manager's — `ViewportInfo::maximized` is what
        // it last told us, so the button puts back a window the user maximized
        // by double-clicking its edge, and nothing here has an answer of its own
        // to go stale. A desktop that never says (some Wayland compositors)
        // leaves it `None`, and the first press asks to maximize.
        if let Some(id) = state.should_minimize.take() {
            ctx.send_viewport_cmd_to(
                viewport_of(state, id),
                egui::ViewportCommand::Minimized(true),
            );
        }
        if let Some(id) = state.should_maximize.take() {
            let viewport = viewport_of(state, id);
            let now = ctx
                .input_for(viewport, |i| i.viewport().maximized)
                .unwrap_or(false);
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Maximized(!now));
        }

        // A window that has just been promoted into the root viewport, wearing
        // the shape of the window that closed. It is the one place the editor
        // resizes a window nobody asked it to resize, and it is here to *undo*
        // one: the root's window is winit's, it cannot be hidden, and so the
        // survivor is drawn in the frame the closed window left behind —
        // maximized, if that is how the window that went was.
        //
        // In two steps, and the second one is why this is a field rather than
        // a `take()`. A maximized window is not resized, so the state has to
        // be asked for first and the rectangle sent only once the window
        // manager says it has been given up: on Wayland the un-maximize comes
        // back as a configure a frame or two later, carrying a size of the
        // compositor's choosing, and a size sent in the same breath as the
        // un-maximize is overwritten before the window ever wears it.
        //
        // The position is sent where there is one to send. Wayland tells no
        // client where its windows are and honours no request to move one, so
        // there this window is placed by the compositor whatever we say.
        if let Some(mut place) = state.should_place {
            let viewport = viewport_of(state, place.window);
            let now = ctx
                .input_for(viewport, |i| i.viewport().maximized)
                .unwrap_or(false);
            if !place.asked {
                ctx.send_viewport_cmd_to(
                    viewport,
                    egui::ViewportCommand::Maximized(place.geometry.maximized),
                );
                place.asked = true;
                state.should_place = Some(place);
                ctx.request_repaint();
            } else if now == place.geometry.maximized {
                if !place.geometry.maximized {
                    let shape = in_points(place.geometry, ctx.zoom_factor());
                    if let Some(size) = shape.size() {
                        ctx.send_viewport_cmd_to(
                            viewport,
                            egui::ViewportCommand::InnerSize(size.into()),
                        );
                    }
                    if let Some(pos) = shape.pos() {
                        ctx.send_viewport_cmd_to(
                            viewport,
                            egui::ViewportCommand::OuterPosition(pos.into()),
                        );
                    }
                }
                state.should_place = None;
            } else if std::time::Instant::now() >= place.until {
                // The window manager is not going to answer. Stop waiting, and
                // let the geometry be read back from whatever it has decided.
                state.should_place = None;
            } else {
                // Nothing else is due to happen until the window manager
                // answers, and its answer arrives as an event that repaints
                // the window it is about — but this is the frame loop of a
                // window that may be idle, so ask.
                ctx.request_repaint();
            }
        }

        // Another process sent us a file one of our windows already holds.
        // Showing it is not enough if the user is looking somewhere else — or
        // has the window minimized, which is what a file manager's double
        // click most often arrives on top of.
        // Wayland's leave to come forward, taken by the focus below or by the
        // window about to be made, and no good to any frame but this one.
        let activation = state.activation.take();
        let is_let = activation.is_some();
        #[cfg(target_os = "linux")]
        winit::platform::wayland::set_activation_token(activation);
        if let Some(id) = state.should_raise.take() {
            let viewport = viewport_of(state, id);
            // Of a hidden application no window can be focused either.
            #[cfg(target_os = "macos")]
            on_macos::unhide();
            // Un-minimize first: a window nobody can see cannot usefully be
            // focused, and on X11, Windows and macOS this is the half that
            // brings it back onto the screen.
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Focus);
            // And on Wayland, where both of those are refused: a client there
            // cannot raise itself or un-minimize itself at all — the protocol
            // has no request for either, and winit's are documented no-ops. A
            // window can only be *activated* with a token issued for a user
            // action, which a launch brings from the desktop. Without one the most
            // that can be said from here is that this window wants attention:
            // the compositor raises it if it is willing to, and marks it in
            // the task bar if it is not. Asked only on Wayland, because
            // elsewhere the focus above has already worked and a window in
            // front demanding attention is a window flashing at nobody.
            if wayland && !is_let {
                ctx.send_viewport_cmd_to(
                    viewport,
                    egui::ViewportCommand::RequestUserAttention(
                        egui::UserAttentionType::Critical,
                    ),
                );
            }
        }

        // A window that is not the root is drawn *inside* the root's frame:
        // that is what an immediate viewport is, and it is what lets two
        // windows share one `AppState` without a lock. The cost is that the
        // root is what drives them — and a minimized window is asked to
        // repaint by nobody, so the other windows would sit there taking
        // clicks nothing ever drew the answer to. So while this window is
        // minimized and there is another one, keep asking: eframe paints a
        // minimized window directly rather than waiting for the desktop to
        // ask, and throttles it, so this costs ten frames a second of a window
        // nobody is looking at and keeps the ones they are looking at alive.
        //
        // Nothing about the settings window in particular — it is every second
        // window, and the settings window is only where it was noticed.
        if state.windows().len() > 1
            && ctx.input(|i| i.viewport().minimized.unwrap_or(false))
        {
            ctx.request_repaint();
        }

        // Not before what was struck ahead of it.
        if state.should_quit && !ui::in_order::is_behind(&ctx) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    /// What every window is cleared to before a frame is drawn — and the only
    /// thing the ghost window is, where the tab it holds has a rounded corner
    /// or is not there at all.
    ///
    /// Nothing, therefore. eframe's default is a dark grey at two thirds alpha,
    /// so a transparent viewport comes up as a smoked-glass rectangle rather
    /// than as the shape drawn in it — and there is one clear colour for every
    /// viewport, so this is the ghost's answer being given to all of them. That
    /// costs the editor's own windows nothing: they are opaque windows whose
    /// alpha the display server ignores, and a `CentralPanel` fills every pixel
    /// of them with the theme's background before anything else is drawn.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.write_everything();
        // `main` starts the editor again once the event loop has let go of the
        // window.
        if self.state.should_restart {
            RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.workers.lsp.shutdown();
        // Same reason: the files this window held are nobody's now, and a
        // claim left behind costs the next window a failed connect to clear.
        self.workers.ipc.shutdown();
    }
}

impl App {
    /// All that makes a restart cost the user nothing: the session, the unsaved
    /// buffers in it, the places, the undo stacks and the preferences.
    fn write_everything(&mut self) {
        self.state.is_ended = !self.state.should_quit;
        // What is already being written goes first, or it could land over what
        // is written below. A disk that does not answer holds nobody here.
        if !self.workers.writes.flush(std::time::Duration::from_secs(3)) {
            eprintln!("settings: what was being written did not end");
        }
        // Written here, synchronously, rather than handed to the fs worker:
        // there is no frame left to miss, and a worker racing process exit
        // would lose the file it was asked to write.
        // What the compositor called this set of windows, so the next start
        // asks for the same one back and every window is mapped where it was
        // left. Read here rather than kept in `AppState`: it is the window
        // layer's answer, it arrives from the compositor a moment after the
        // program starts, and this is the only place it is wanted.
        if let Err(err) = named(self.state.session()).save_last() {
            eprintln!("session: {err}");
        }
        // And where every file was, including the ones no tab holds any more.
        // A cache, so a failure to write it is a line on stderr and nothing
        // else — there is nothing here the user typed.
        if let Err(err) = self.state.places().save() {
            eprintln!("places: {err}");
        }
        // And the colours on screen, so the next start does not draw them plain.
        if let Some(bytes) = self.state.highlights_to_write()
            && let Err(err) = crate::user::highlights::save(&bytes) {
                eprintln!("highlights: {err}");
            }
        // And how the files got that way — the ones open and the ones closed
        // along the way — so the first Ctrl+Z in the morning takes back last
        // night's last keystroke. `None` is a session that edited nothing,
        // closed nothing and asked for nothing: the file on disk is already
        // what we would write, so it is not touched.
        if let Some(histories) = self.state.undo_histories()
            && let Err(err) = histories.save() {
                eprintln!("undo: {err}");
            }
        // Preferences changed with a chord (zoom, font size, word wrap) are
        // still preferences, so they go back to the file they came from — the
        // first window's, which is the window the file follows. A second
        // window's are its own and went into the session with it.
        if let Err(err) = self.state.settings().save(self.state.settings_unreadable()) {
            eprintln!("settings: {err}");
        }
        // And the two files with a clock of their own, when the clock had not
        // run out: a gap dragged or a colour picked in the last half second is
        // a change like any other, and exit is where its frame loop stops.
        let (metrics, colors) = self.state.unwritten();
        if metrics && let Err(err) = self.state.metrics().save() {
            eprintln!("theme: {err}");
        }
        for shade in &colors {
            if let Err(err) = self.state.theme().colors(*shade).save(*shade) {
                eprintln!("{}: {err}", shade.file());
            }
        }
        if !colors.is_empty() && let Err(err) = crate::user::save_icon(self.state.theme().icon) {
            eprintln!("icon: {err}");
        }
        // And the four the settings window edits, for the same reason: a
        // hover delay dragged and the editor closed a moment later is a
        // number that would otherwise never reach the file.
        for file in self.state.unwritten_user_files() {
            if let Some(Err(err)) = self.state.write_user_file_now(file) {
                eprintln!("{file:?}: {err}");
            }
        }
        if let Some((name, file)) = self.state.unwritten_scheme()
            && let Err(err) = file.save(name)
        {
            eprintln!("{name}: {err}");
        }
    }
}

/// Hand a drag to the compositor, which is the only thing on Wayland that can
/// draw it where the pointer is.
///
/// The gesture is the same one it was: the shapes are the shapes the X11 ghost
/// would have been drawn from, rendered here into a picture the compositor
/// carries. What changes is who owns the pointer from now on — it does, until
/// the button goes up — so the drop is settled the same way any drop from
/// another program is, through `wl_data_device`, and this window will hear
/// nothing more about the pointer until it is over.
///
/// Once per drag: the picture does not follow the pointer, the compositor does
/// that with the picture it already has.
#[cfg(target_os = "linux")]
fn hand_to_compositor(
    ctx: &egui::Context,
    state: &mut AppState,
    workers: &Workers,
    handle: &mut Option<CompositorDrag>,
    ghost: ui::Ghost,
) {
    use winit::platform::wayland::DragIcon;

    // One at a time, and one is already in the air.
    if handle.is_some() {
        return;
    }
    // And only for a drag that has somewhere to go. The ghost is recorded for
    // any drag that leaves the window; `carrying` is what says the drop would
    // be taken — the only tab of the only window is outside and going nowhere,
    // and handing that to the compositor would take the pointer away for a
    // gesture that then refuses itself.
    // Another program takes any tab, since the tab stays where it is.
    if state.carrying().is_none() && !ghost.hand_over {
        return;
    }
    let Some(image) = ui::ghost_image::render(ctx, &ghost) else {
        return;
    };

    let icon = DragIcon {
        argb: image.argb,
        width: image.width,
        height: image.height,
        scale: image.scale,
        // Where it was picked up, in the picture's own pixels, so the thing
        // stays under the pointer exactly where the hand closed on it — plus
        // the air the picture has around it, which moved the thing that far
        // down and right inside its own buffer. In *pixels*: the grab is in
        // egui's points, and a point is `pixels_per_point` of them.
        hotspot: (
            (ghost.grab.x * ctx.pixels_per_point()).round() as i32 + image.pad,
            (ghost.grab.y * ctx.pixels_per_point()).round() as i32 + image.pad,
        ),
    };

    let Some(started) = winit::platform::wayland::start_drag(offered(&handed_files(state, &ghost)), Some(icon), !ghost.hand_over) else {
        return;
    };
    *handle = Some(CompositorDrag { handle: started, hand_over: ghost.hand_over });

    // From here it is a drop looking for a window, exactly as it is once the
    // button goes up on X11 — because the button going up is the one thing
    // this window will not be told about. `pending_drop` is what the window it
    // lands on claims, and what `DropGaveUp` puts back if nobody does.
    //
    // The window it came out of first: this runs after every window has been
    // drawn, so "the current window" is whichever was drawn last, and a tab
    // taken out of one window would be looked up in another — reading the
    // wrong tab, and filing the drop as having come from a window it never
    // touched, which is then the window that refuses to take it back.
    let from = viewport_of(state, ghost.window);
    state.apply(Action::FocusWindow(ghost.window), workers);
    state.apply(ghost.what.dropped_outside(), workers);
    state.apply(Action::Carrying(None), workers);
    // egui is still holding a drag whose release it will never see — the
    // compositor has the pointer now — and a widget left dragged swallows
    // every hover and every click after it.
    ui::handed_over_drag_of(ctx, from);
}

/// Let Windows carry files to another program. The drag here is over at once:
/// let go of over a window of ours, they arrive as files dropped by anybody.
#[cfg(windows)]
fn hand_to_windows(ctx: &egui::Context, state: &mut AppState, workers: &Workers, ghost: ui::Ghost) {
    match torn_off(ctx, state, &ghost) {
        Some(tear) => {
            state.apply(tear, workers);
            ctx.request_repaint();
        }
        None => on_windows::drag_out(handed_files(state, &ghost)),
    }
    state.apply(Action::Carrying(None), workers);
    ui::handed_over_drag_of(ctx, viewport_of(state, ghost.window));
}

/// The same on a Mac.
#[cfg(target_os = "macos")]
fn hand_to_a_mac(ctx: &egui::Context, state: &mut AppState, workers: &Workers, ghost: ui::Ghost) {
    on_macos::drag_out(&handed_files(state, &ghost));
    state.apply(Action::Carrying(None), workers);
    ui::handed_over_drag_of(ctx, viewport_of(state, ghost.window));
}

/// What makes a window of a tab in the air: Shift, where no window of ours is.
#[cfg(windows)]
fn torn_off(ctx: &egui::Context, state: &AppState, ghost: &ui::Ghost) -> Option<Action> {
    let ui::Carrying::Tab(index) = ghost.what else { return None };
    let at = ghost.at?;
    let from = state.win_by(ghost.window)?;
    let is_held = ctx.input_for(viewport_of(state, ghost.window), |i| i.modifiers.shift);
    if !is_held || state.carrying().is_none() || from.chosen_with(index).len() >= from.tabs.len() {
        return None;
    }
    let is_over = |id| ctx.input_for(viewport_of(state, id), |i| i.viewport().inner_rect).is_some_and(|rect| rect.contains(at));
    (!state.windows().iter().any(|win| is_over(win.id))).then_some(Action::TearOff { from: ghost.window, index, corner: at - ghost.grab })
}

/// Notice that a drag the compositor was carrying is over.
///
/// Polled rather than delivered: a drag *source* has no place in winit's event
/// vocabulary on any backend, and two atomics read once a frame are cheaper
/// than a variant every program matching on window events would have to know.
#[cfg(target_os = "linux")]
fn compositor_drag_ended(
    ctx: &egui::Context,
    state: &mut AppState,
    workers: &Workers,
    handle: &mut Option<CompositorDrag>,
) {
    let Some(drag) = handle.as_ref() else {
        return;
    };
    if !drag.handle.finished() {
        // No pointer events arrive while the compositor has the pointer, so
        // nothing else would bring us back to look again.
        ctx.request_repaint();
        return;
    }
    let given_up = match drag.hand_over {
        true => Action::DropHandedOver,
        false => Action::DropGaveUp { at_top: drag.handle.at_top() },
    };
    *handle = None;
    // Whether anything is still waiting is the whole of the answer. One of our
    // windows claims the drop as it arrives — `ui::dropped` — so a drop that
    // landed there is already settled by now. Anything still waiting landed
    // somewhere that is not a window of ours. That is a window of its own, as
    // for a tab let go of over the desktop — unless it was for the program there.
    if state.dropped_waiting() {
        state.apply(given_up, workers);
    }
}

/// The mime type a drag of ours says it is. It matches the one
/// `vendor/winit`'s Wayland backend looks for, which is what makes a tab
/// dropped on another of our windows arrive as a tab rather than as the file
/// it happens to be showing.
#[cfg(target_os = "linux")]
const OURS: &str = "application/x-winit-drag";

/// A drag the compositor is carrying, and whether it is for another program.
#[cfg(target_os = "linux")]
struct CompositorDrag {
    handle: winit::platform::wayland::DragHandle,
    hand_over: bool,
}

/// The files another program is offered: none unless the drag is for one, or it
/// would open what becomes a window here. A tab never saved is no file.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn handed_files(state: &AppState, ghost: &ui::Ghost) -> Vec<std::path::PathBuf> {
    if !ghost.hand_over {
        return Vec::new();
    }
    match &ghost.what {
        ui::Carrying::Paths(paths) => paths.clone(),
        ui::Carrying::Tab(index) => state
            .win_by(ghost.window)
            .and_then(|win| win.tabs.get(*index))
            .and_then(|tab| state.doc_of(tab.id)?.path.clone())
            .into_iter()
            .collect(),
    }
}

/// What a drag is offered as, best first. Ours says only that it belongs to
/// this program — the *what* is in `pending_drop`, which needs no describing —
/// and the files are for a program that is not this one.
#[cfg(target_os = "linux")]
fn offered(files: &[std::path::PathBuf]) -> Vec<winit::platform::wayland::DragData> {
    use winit::platform::wayland::DragData;
    let mut data = vec![DragData { mime_type: OURS.into(), bytes: Vec::new() }];
    if !files.is_empty() {
        data.push(DragData { mime_type: "text/uri-list".into(), bytes: uri_list(files) });
    }
    data
}

/// Paths as `text/uri-list`, which is what every file manager and every
/// program that takes a file speaks.
#[cfg(target_os = "linux")]
fn uri_list(paths: &[std::path::PathBuf]) -> Vec<u8> {
    let mut out = String::new();
    for path in paths {
        out.push_str(&crate::state::paths::file_url(path));
        out.push_str("\r\n");
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::{geometry, path_arg};
    use crate::state::AppState;
    use crate::workers::Workers;
    use std::path::PathBuf;

    /// What is asked in a window comes to that one, and the others never see it.
    #[test]
    fn a_paste_asked_in_a_second_window_comes_to_it() {
        use crate::state::action::ClipOp;
        use egui::Event;
        let (root, other) = (crate::state::window::WindowId(1), crate::state::window::WindowId(2));
        let ctx = egui::Context::default();
        let mut handed = super::Handed::default();
        let pass = |handed: &mut super::Handed, told: Vec<Event>| {
            let (mut first, mut second) = (Vec::new(), Vec::new());
            let _ = crate::testing::frame(&ctx, egui::RawInput { events: told, ..Default::default() }, |ui| {
                let ctx = ui.ctx();
                handed.come(ctx, root);
                handed.give(ctx, root);
                first = ctx.input_mut(|i| std::mem::take(&mut i.events));
                handed.give(ctx, other);
                second = ctx.input_mut(|i| std::mem::take(&mut i.events));
            });
            (first, second)
        };
        let paste = || Event::Paste("x".into());
        handed.ask(&ctx, ClipOp::Paste, other);
        assert_eq!(pass(&mut handed, vec![]), (vec![], vec![]));
        assert_eq!(pass(&mut handed, vec![paste()]), (vec![], vec![paste()]));
        // The next one is the key struck in the first window, and is its.
        assert_eq!(pass(&mut handed, vec![paste()]), (vec![paste()], vec![]));

        handed.ask(&ctx, ClipOp::Paste, root);
        assert_eq!(pass(&mut handed, vec![paste()]), (vec![paste()], vec![]));
        handed.ask(&ctx, ClipOp::Cut, other);
        assert_eq!(pass(&mut handed, vec![]), (vec![], vec![Event::Cut]));

        // Nothing on the clipboard: it is not waited for.
        handed.ask(&ctx, ClipOp::Paste, other);
        for _ in 0..=super::FRAMES_TO_PASTE {
            pass(&mut handed, vec![]);
        }
        assert_eq!(pass(&mut handed, vec![paste()]), (vec![paste()], vec![]));
    }

    /// A window keeps the shape the user made it, on a display server that
    /// will not say where its windows are.
    ///
    /// Wayland answers `inner_position` with an error, and egui builds
    /// `inner_rect` out of a position — so the size arrived as `None` and
    /// every window came back at the size compiled in, session or no session.
    /// The size is not in doubt there: it is what the window was just laid
    /// out in.
    #[test]
    fn a_window_with_no_rectangle_still_remembers_how_big_it_was() {
        let (workers, _inbox) = Workers::new();
        let mut state = AppState::default();
        let id = state.windows()[0].id;

        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            // What Wayland gives: a size, and no rectangle either side of it.
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1234.0, 567.0),
            )),
            ..Default::default()
        };
        let _ = crate::testing::frame(&ctx, raw, |ui| {
            let ctx = ui.ctx().clone();
            geometry(&ctx, &mut state, &workers, id);
        });

        let geometry = state.win_by(id).unwrap().geometry;
        assert_eq!((geometry.w, geometry.h), (1234.0, 567.0));
        // And it is a size worth restoring, which is the whole point of
        // writing it down.
        assert_eq!(geometry.size(), Some([1234.0, 567.0]));
    }

    /// What is kept is what the window manager deals in, whatever the zoom, and
    /// a window made at that zoom is asked for in points.
    #[test]
    fn a_zoomed_window_comes_back_the_size_and_the_place_it_was() {
        let (workers, _inbox) = Workers::new();
        let mut state = AppState::default();
        let id = state.windows()[0].id;
        let ctx = egui::Context::default();
        ctx.set_zoom_factor(2.0);
        let window = egui::Rect::from_min_size(egui::pos2(50.0, 20.0), egui::vec2(600.0, 400.0));
        for _ in 0..2 {
            let mut raw = egui::RawInput { screen_rect: Some(window), ..Default::default() };
            let info = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
            (info.outer_rect, info.inner_rect) = (Some(window), Some(window));
            let _ = crate::testing::frame(&ctx, raw, |ui| {
                let ctx = ui.ctx().clone();
                geometry(&ctx, &mut state, &workers, id);
            });
        }
        let kept = state.win_by(id).unwrap().geometry;
        assert_eq!((kept.pos(), kept.size()), (Some([100.0, 40.0]), Some([1200.0, 800.0])));

        let made = super::made_at(&ctx, id, kept);
        assert_eq!((made.pos(), made.size()), (Some([50.0, 20.0]), Some([600.0, 400.0])));
        ctx.set_zoom_factor(1.0);
        let _ = crate::testing::frame(&ctx, egui::RawInput::default(), |_| {});
        assert_eq!(super::made_at(&ctx, id, kept), made, "zooming moves no window");
    }

    /// Kept on a screen of twice the scale, a window made by the main one's comes
    /// to it: first there, and then as big as that one draws it.
    #[test]
    fn a_window_comes_back_to_a_screen_of_another_scale() {
        use egui::{ViewportCommand, pos2, vec2};
        let kept = crate::user::session::Geometry { x: 1000.0, y: 50.0, w: 700.0, h: 500.0, scale: 2.0, ..Default::default() };
        for zoom in [1.0, 1.25] {
            let (mut outer, mut inner, mut scale) = (pos2(1000.0, 50.0), vec2(700.0, 500.0), 1.0);
            let mut steps = 0;
            while let Some(step) = super::towards(kept, outer, inner, scale, zoom) {
                match step {
                    ViewportCommand::OuterPosition(at) => {
                        outer = (at.to_vec2() * zoom * scale).to_pos2();
                        // What Windows does of a window that changes screens, or fails to.
                        scale = if outer.x >= 1920.0 { 2.0 } else { 1.0 };
                    }
                    ViewportCommand::InnerSize(size) => inner = size * zoom * scale,
                    _ => panic!("another step"),
                }
                steps += 1;
                assert!(steps < 5, "{outer} {inner}");
            }
            assert_eq!((outer, inner.round()), (pos2(2000.0, 100.0), vec2(1400.0, 1000.0)));
        }
        // On a screen it was right on, nothing is done.
        let same = crate::user::session::Geometry { scale: 1.5, ..kept };
        assert!(super::towards(same, pos2(1500.0, 75.0), vec2(1050.0, 750.0), 1.5, 1.0).is_none());
    }

    /// Started by a double click, no folder was chosen.
    #[test]
    fn the_folder_a_program_is_in_is_no_project() {
        let exe = std::env::current_exe().unwrap();
        assert!(super::is_where_programs_are(exe.parent().unwrap()));
        assert!(!super::is_where_programs_are(crate::testing::temp_root()));
        #[cfg(windows)]
        assert!(super::is_where_programs_are(std::path::Path::new(r"c:\windows\system32")));
    }

    /// Let go of over a browser, a tab or a row of the tree becomes a window and
    /// the browser is offered no file. With Ctrl it is the other way round.
    #[cfg(any(target_os = "linux", target_os = "macos", windows))]
    #[test]
    fn only_a_key_hands_a_drag_to_another_program() {
        use crate::state::action::Action;
        use crate::ui::Carrying;
        let (workers, _inbox) = Workers::new();
        let mut state = AppState::default();
        let file = crate::testing::temp_path("dragged-out.rs");
        state.apply(Action::NewFile, &workers);
        state.apply(Action::NewFile, &workers);
        let window = state.win().id;
        let saved = state.win().tabs[0].id;
        let doc = state.view(saved).unwrap().doc;
        state.docs[doc].path = Some(file.clone());

        let ctx = egui::Context::default();
        let ghost = |what: Carrying, held: bool| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
            let key = if cfg!(target_os = "macos") { egui::Modifiers::ALT } else { egui::Modifiers::CTRL };
            let modifiers = if held { key } else { egui::Modifiers::NONE };
            let raw = egui::RawInput { screen_rect: Some(screen), events: vec![egui::Event::ModifiersChanged(modifiers), egui::Event::PointerMoved(egui::pos2(900.0, 20.0))], ..Default::default() };
            let mut out = None;
            let _ = crate::testing::frame(&ctx, raw, |ui| {
                let tab = egui::Rect::from_min_size(egui::pos2(890.0, 10.0), egui::vec2(100.0, 30.0));
                crate::ui::carried(ui.ctx(), window, tab, egui::pos2(900.0, 20.0), what.clone(), |_, _| ());
                out = ui.ctx().data(|d| d.get_temp::<crate::ui::Ghost>(crate::ui::ghost_id()));
            });
            out.expect("a ghost was recorded")
        };
        for (what, files) in [
            (Carrying::Tab(0), vec![file.clone()]),
            (Carrying::Tab(1), vec![]),
            (Carrying::Paths(vec![file.clone()]), vec![file.clone()]),
        ] {
            assert!(super::handed_files(&state, &ghost(what.clone(), false)).is_empty());
            assert_eq!(super::handed_files(&state, &ghost(what, true)), files);
        }
        #[cfg(target_os = "linux")]
        {
            let types = |files: &[PathBuf]| super::offered(files).into_iter().map(|data| data.mime_type).collect::<Vec<_>>();
            assert_eq!(types(&[]), [super::OURS]);
            assert_eq!(types(&[file]), [super::OURS, "text/uri-list"]);
        }

        // Handed over, it opens nothing here and the tab stays.
        state.apply(Action::DropTab(0), &workers);
        state.apply(Action::DropHandedOver, &workers);
        assert!(!state.dropped_waiting());
        assert_eq!((state.windows().len(), state.win().tabs.len()), (1, 2));
        state.apply(Action::DropTab(0), &workers);
        state.apply(Action::DropGaveUp { at_top: false }, &workers);
        assert_eq!(state.windows().len(), 2);
    }

    /// What a file manager hands us through the desktop entry, and what a
    /// shell hands us, are the same file.
    #[test]
    fn a_uri_argument_is_a_path() {
        assert_eq!(
            path_arg("file:///home/a/My%20Notes.md"),
            PathBuf::from("/home/a/My Notes.md")
        );
        assert_eq!(
            path_arg("file://localhost/tmp/x.rs"),
            PathBuf::from("/tmp/x.rs")
        );
        assert_eq!(path_arg("/tmp/x.rs"), PathBuf::from("/tmp/x.rs"));
        // A percent that is not an escape is a character in a file name.
        assert_eq!(path_arg("file:///tmp/100%"), PathBuf::from("/tmp/100%"));
        // Not this machine: left alone, so it fails as an argument rather
        // than opening some unrelated local path.
        assert_eq!(
            path_arg("file://elsewhere/tmp/x"),
            PathBuf::from("file://elsewhere/tmp/x")
        );
    }
}
