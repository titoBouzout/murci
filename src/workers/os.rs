//! Talking to the desktop: the file manager, the default application, a
//! terminal, a second window, and the *file* clipboard.
//!
//! Every function here spawns a subprocess, so none of them may be called from
//! the UI thread. Each takes the action sender, does its work on a thread of
//! its own, and reports back the same way any other worker does. They are
//! one-shot threads rather than a long-lived worker because there is no state
//! to keep and no ordering to preserve — except the clipboard fallback, which
//! is a single global for the case where no clipboard tool is installed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
#[cfg(not(any(windows, target_os = "macos")))]
use std::sync::Mutex;

use crossbeam_channel::Sender;

use crate::state::progress::{Ended, Reporter, Work};
use crate::state::action::{Action, ClipOp, Landing};
use crate::user::settings::Tool;
use crate::workers::fs::Quiet;
use crate::workers::program::{self, Running};

pub mod administrator;
#[cfg(target_os = "linux")]
pub mod dialogs;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(windows)]
pub mod windows;
#[cfg(target_os = "macos")]
use macos as native;
#[cfg(windows)]
use windows as native;

/// What a file cut/copy put on the clipboard, remembered in case the desktop
/// has no clipboard tool we can drive (or we cannot read back what we wrote).
/// Windows and a Mac always have a clipboard, and this would only be an old
/// answer to it.
#[cfg(not(any(windows, target_os = "macos")))]
static FALLBACK: Mutex<Option<(bool, Vec<PathBuf>)>> = Mutex::new(None);

/// Everything spawned here is a program the user is about to look at, so it is
/// detached from our streams and — the part that is not obvious — started with
/// no *stale* startup notification in its environment.
///
/// A desktop launcher hands the program it starts a one-shot token saying
/// "this launch is what the user just asked for", in `XDG_ACTIVATION_TOKEN` on
/// Wayland and `DESKTOP_STARTUP_ID` on X11. Ours is still in this process's
/// environment from the moment the editor itself was launched, and a child
/// inherits it: the terminal comes up presenting a token that was spent
/// minutes or days ago, the compositor treats a spent token as a launch that
/// is *not* what the user just asked for, and refuses to focus the window —
/// so it opens behind the editor with its taskbar entry blinking instead.
/// Removing it leaves the child with no claim to make, which is the case
/// compositors handle by focusing a new window normally.
///
/// A *fresh* token would be better still, since it is what the compositor is
/// actually asking for. It cannot be had from here: it is requested from the
/// window, through the connection to the compositor, and eframe keeps the
/// winit window to itself. There is nothing else in this process that could
/// ask, so this is as close as it gets.
fn detached(command: &mut Command) -> &mut Command {
    command
        .env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
}

/// Run a detached command, reporting only failure to *start* it. Whether the
/// file manager then liked the path is its business, not ours.
#[cfg(not(any(windows, target_os = "macos")))]
fn spawn(task: &mut Reporter, mut command: Command, what: &str) {
    let result = detached(&mut command).spawn();
    match result {
        Ok(mut child) => {
            // Reaped when it ends, or each one leaves an entry in the process
            // table for as long as the editor runs.
            crate::workers::start("os", move || _ = child.wait());
        }
        Err(err) => {
            task.fail(format!("{what}: {err}"));
        }
    }
}

/// The first of several commands that starts. Desktops disagree about which
/// terminal, which opener and which clipboard tool exist.
#[cfg(not(any(windows, target_os = "macos")))]
fn spawn_first(task: &mut Reporter, candidates: Vec<Command>, what: &str) {
    for mut command in candidates {
        if let Ok(mut child) = detached(&mut command).spawn() {
            crate::workers::start("os", move || _ = child.wait());
            return;
        }
    }
    task.fail(format!("{what}: nothing to run it with"));
}

/// Hand a file or an address to whatever the desktop opens it with. On Windows
/// never through `cmd`: it reads an `&` in an address as the start of another
/// command, and the address came out of a document.
fn hand_over(task: &mut Reporter, target: impl AsRef<std::ffi::OsStr>, what: &str) {
    #[cfg(windows)]
    let handed = windows::open(Path::new(&target));
    #[cfg(target_os = "macos")]
    let handed = macos::open([target.as_ref()]);
    #[cfg(any(windows, target_os = "macos"))]
    if let Err(err) = handed {
        task.fail(format!("{what}: {err}"));
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let mut command = Command::new("xdg-open");
        command.arg(target);
        spawn(task, command, what);
    }
}

/// Hand an address to a program of the user's, detached, and reap it when it
/// ends. One that fails says so; what it printed is its own.
pub fn hand_to(actions: &Sender<Action>, program: String, url: String) {
    let actions = actions.clone();
    crate::workers::start("os", move || {
        let error = match detached(Command::new(&program).arg(url)).spawn().and_then(|mut child| child.wait()) {
            Ok(status) if status.success() => return,
            Ok(status) => format!("{program}: {status}"),
            Err(err) => format!("{program}: {err}"),
        };
        let _ = actions.send(Action::Error(error));
    });
}

/// Run one of the user's tools on a file, in the folder it is in. What it
/// printed is its own; what it was making when it failed or was stopped goes.
pub fn run_tool(actions: &Sender<Action>, quiet: Quiet, tool: Tool, path: PathBuf) {
    let cancel = Arc::new(AtomicBool::new(false));
    let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
    let mut task = Work::new(format!("{}: {name}", tool.name)).stopped_at(&cancel).start(actions);
    crate::workers::start("os", move || {
        let _quiet = quiet.wait();
        match use_tool(&tool, &path, &cancel) {
            Ok(()) => {}
            Err(_) if cancel.load(Ordering::Relaxed) => task.finish(Ended::Stopped),
            Err(why) => task.fail(format!("{}: {why}", tool.name)),
        }
    });
}

fn use_tool(tool: &Tool, path: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let taken = |path: &Path| path.symlink_metadata().is_ok();
    let made = tool.makes().map(|extension| {
        let mut made = path.as_os_str().to_owned();
        made.push(format!(".{extension}"));
        let made = PathBuf::from(made);
        if taken(&made) { free_name(&made, taken) } else { made }
    });
    let argv = tool.argv_for(path, made.as_deref());
    let (program, args) = argv.split_first().ok_or("its argv is empty")?;
    let mut command = program::quiet(program::on_path(program).unwrap_or_else(|| program.into()));
    detached(&mut command).args(args);
    if let Some(folder) = path.parent() {
        command.current_dir(folder);
    }
    let mut child = Running::start(&mut command).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => format!("{program} is not installed"),
        _ => err.to_string(),
    })?;
    match program::wait(&mut child, cancel) {
        Ok(status) if status.success() => Ok(()),
        ended => {
            if let Some(made) = made.filter(|made| taken(made)) {
                super::delete::file(&made).map_err(|err| format!("{} was left half made: {err}", made.display()))?;
            }
            Err(ended.map_or_else(|err| err.to_string(), |status| status.to_string()))
        }
    }
}

/// Show paths in the desktop's file manager: the containing folder for a file,
/// the folder itself for a folder. Where the platform can select the items as
/// well, it does — and where it can only select one, the first wins.
pub fn reveal(actions: &Sender<Action>, paths: Vec<PathBuf>) {
    let actions = actions.clone();
    crate::workers::start("os", move || { let mut task = Work::new("Showing in the file manager").start(&actions);
        let Some(path) = paths.first().cloned() else {
            return;
        };
        // A folder is revealed by opening it. Selecting it in the folder above
        // would answer a question nobody asked: the user pointed at the folder
        // because they want to see what is inside it.
        if path.is_dir() {
            hand_over(&mut task, &path, "reveal");
            return;
        }
        select(&mut task, &paths);
    });
}

#[cfg(windows)]
fn select(task: &mut Reporter, paths: &[PathBuf]) {
    if let Err(err) = windows::reveal(paths) {
        task.fail(format!("reveal: {err}"));
    }
}

#[cfg(target_os = "macos")]
fn select(task: &mut Reporter, paths: &[PathBuf]) {
    if let Err(err) = macos::reveal(paths) {
        task.fail(format!("reveal: {err}"));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn select(task: &mut Reporter, paths: &[PathBuf]) {
    let Some(path) = paths.first() else { return };
        // Freedesktop: ask the file manager to show and select the items, and
        // fall back to simply opening the folder when no one answers.
        let uris = paths
            .iter()
            .map(|p| crate::state::paths::file_url(p))
            .collect::<Vec<_>>()
            .join(",");
        let mut show = Command::new("dbus-send");
        show.args([
            "--session",
            "--print-reply",
            "--dest=org.freedesktop.FileManager1",
            "/org/freedesktop/FileManager1",
            "org.freedesktop.FileManager1.ShowItems",
            &format!("array:string:{uris}"),
            "string:",
        ]);
        let selected = show
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if selected {
            return;
        }
        hand_over(task, container(path), "reveal");
}

/// The folder a reveal should land in.
fn container(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent().unwrap_or(path).to_path_buf()
    }
}

/// Hand paths to the desktop: a file to whatever opens it, a folder to a
/// terminal started there. One thread for the lot, since each is a spawn.
pub fn open(actions: &Sender<Action>, paths: Vec<PathBuf>) {
    let actions = actions.clone();
    crate::workers::start("os", move || { let mut task = Work::new("Opening with the desktop").start(&actions);
        for path in paths {
            if !path.is_dir() {
                hand_over(&mut task, &path, "open");
                continue;
            }
            terminal_in(&mut task, &path);
        }
    });
}

/// `TERMINAL` where somebody says which, or the first there is.
#[cfg(windows)]
fn terminal_in(task: &mut Reporter, path: &Path) {
    let said = std::env::var_os("TERMINAL").map(|program| (PathBuf::from(program), ""));
    let mut why = "nothing to run it with".to_string();
    for (program, args) in said.into_iter().chain(windows::terminals()) {
        match windows::start(&program, args, Some(path)) {
            Ok(()) => return,
            Err(err) => why = format!("{}: {err}", program.display()),
        }
    }
    task.fail(format!("open terminal: {why}"));
}

/// An application by its name, `TERMINAL` where somebody says which: a Mac's
/// are no programs on the `PATH`.
#[cfg(target_os = "macos")]
fn terminal_in(task: &mut Reporter, path: &Path) {
    let program = std::env::var_os("TERMINAL").unwrap_or_else(|| "Terminal".into());
    if let Err(err) = macos::open(["-a".as_ref(), program.as_os_str(), path.as_os_str()]) {
        task.fail(format!("open terminal: {err}"));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn terminal_in(task: &mut Reporter, path: &Path) {
            let mut candidates: Vec<Command> = Vec::new();
            let mut add = |program: &str| {
                let mut c = Command::new(program);
                // Said twice on purpose, because neither alone is enough: the
                // flag for the terminals that have one, and the working
                // directory of the process for the ones that do not.
                c.args(where_it_starts(program, path));
                c.current_dir(path);
                candidates.push(c);
            };
            if let Some(term) = std::env::var_os("TERMINAL") {
                add(&term.to_string_lossy());
            }
            for term in [
                "x-terminal-emulator",
                "kgx",
                "ptyxis",
                "gnome-terminal",
                "konsole",
                "xfce4-terminal",
                "alacritty",
                "kitty",
                "foot",
                "wezterm",
                "xterm",
            ] {
                add(term);
            }
            spawn_first(task, candidates, "open terminal");
}

/// How a terminal is *told* which folder to start in, on top of being started
/// there.
///
/// Inheriting the working directory is not enough, and the reason it fails is
/// the reason it fails only sometimes. A terminal that draws its own window
/// forks the shell itself and the shell inherits our directory; a terminal that
/// hands the request to a copy of itself already running — konsole, GNOME's
/// Console and Terminal, Ptyxis, wezterm's gui server — is a *client* that
/// exits immediately, and the shell is forked by that other process, in
/// whatever directory it was started in. So the first folder you open lands
/// right (there was no server, ours became it) and every one after it lands in
/// the home directory. Konsole has a second way to lose it even without a
/// server: a profile with an initial directory of its own overrides the one it
/// inherited, and `--workdir` overrides the profile.
///
/// Naming the folder is the only form that survives all of that. A terminal not
/// in this list gets nothing rather than a guess: an unknown flag is a terminal
/// that starts, prints a usage message and exits, which looks exactly like the
/// menu entry doing nothing.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
fn where_it_starts(program: &str, path: &Path) -> Vec<std::ffi::OsString> {
    // What it *is*, rather than what it was called: `x-terminal-emulator` is
    // the system's alternative and is a symlink to one of the others, and
    // `$TERMINAL` may name any of them by path. Asking konsole for a folder
    // works; asking the name konsole is reached by does not.
    let name = real_name(program);
    let args: &[&str] = match name.as_str() {
        "konsole" => &["--workdir"],
        "gnome-terminal" | "kgx" | "ptyxis" | "xfce4-terminal" | "foot" | "tilix"
        | "mate-terminal" | "lxterminal" | "alacritty" => &["--working-directory"],
        "kitty" => &["--directory"],
        "wezterm" => &["start", "--cwd"],
        // xterm, urxvt, st and `x-terminal-emulator` (which is whichever of
        // them the system picked) have no such flag — and no server either, so
        // the directory they are started in is the one they use.
        _ => &[],
    };
    if args.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<std::ffi::OsString> = args.iter().map(std::ffi::OsString::from).collect();
    out.push(path.as_os_str().to_os_string());
    out
}

/// The name of the program a command line would actually run: found on `PATH`
/// when it is a bare name, then followed to the end of its symlinks. Falls back
/// to the name as written, which is all a lookup that finds nothing can say.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
fn real_name(program: &str) -> String {
    let written = Path::new(program);
    let found = if written.components().count() > 1 {
        written.to_path_buf()
    } else {
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
            .map(|dir| dir.join(program))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| written.to_path_buf())
    };
    let resolved = crate::disk::real(&found).unwrap_or(found);
    resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| program.to_string())
}

/// Hand paths to the desktop's *chooser* rather than to the default
/// application: "open this with…", the entry a file manager has beside "open".
///
/// There is no one command for it, because it is a dialog the desktop owns
/// rather than a program:
///
/// - **Freedesktop** has it in the portal, which is what a sandboxed
///   application uses to open anything: `OpenURI.OpenFile` with `ask: true` is
///   the chooser, drawn by whichever portal backend is installed — GNOME's,
///   KDE's, or the GTK one everything else falls back to.
/// - **Windows** has the dialog in the shell itself, exactly as double-clicking
///   an unknown file raises it.
/// - **macOS** has no chooser a command line can raise — `open -a` wants the
///   application named. There, and anywhere the portal does not answer, the
///   file goes to whatever opens it and the status line says the chooser was
///   not available, rather than the menu entry appearing to do nothing.
///
/// One path at a time, in order: `chooser` does not come back until that file's
/// dialog has been answered, so the user is asked about the second file after
/// they have decided about the first, rather than by a stack of identical
/// windows.
pub fn open_with(actions: &Sender<Action>, paths: Vec<PathBuf>) {
    let actions = actions.clone();
    crate::workers::start("os", move || {
        for path in paths {
            if chooser(&path) {
                continue;
            }
            let _ = actions.send(Action::Status(format!(
                "no application chooser here: opening {} with the default",
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string())
            )));
            let mut task = Work::new("Opening with the desktop").start(&actions);
            hand_over(&mut task, &path, "open with");
        }
    });
}

/// Raise the desktop's application chooser for one path and wait for it to be
/// answered. Whether it was raised is what comes back — the fallback needs to
/// know; a dialog the user cancelled *was* raised, and opening the file with
/// the default application because they said no would be the opposite of what
/// they asked for.
#[cfg(windows)]
fn chooser(path: &Path) -> bool {
    windows::open_with(path).is_ok()
}

/// Everywhere without a chooser to raise — macOS, and any unix the portal is
/// not on. The caller opens the file with the default application and says so.
#[cfg(not(any(windows, target_os = "linux")))]
fn chooser(_path: &Path) -> bool {
    false
}

/// The freedesktop portal's chooser. `OpenURI` — the method that takes a URI —
/// is not the way to a local file: the portal refuses a `file://` URI outright
/// (a request that answers with response 2 and no dialog, which is what "Open
/// With…" did before), because a file is passed as an open descriptor, so the
/// portal can see what it is being asked to hand over rather than take our word
/// for a path. That is `OpenURI.OpenFile`, and it needs a real D-Bus
/// connection: a descriptor cannot be sent down a command line.
///
/// The whole exchange happens on this thread, and the connection stays up until
/// the answer arrives, because the portal watches the caller's bus name and
/// cancels the request when it goes away — a call made and dropped takes its own
/// dialog down with it.
#[cfg(target_os = "linux")]
fn chooser(path: &Path) -> bool {
    use std::collections::HashMap;
    use std::os::fd::AsFd;
    use std::sync::atomic::{AtomicU64, Ordering};
    use zbus::blocking::{Connection, Proxy};
    use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};

    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(connection) = Connection::session() else {
        return false;
    };
    // Where the answer will come back, worked out before the call rather than
    // taken from its reply: the backend may answer while the reply is still on
    // its way, and a listener attached afterwards would miss it. The portal
    // builds this path from our bus name and the token we hand it, so the token
    // only has to be one this connection has not used.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let Some(unique) = connection.inner().unique_name().map(|n| n.to_string()) else {
        return false;
    };
    let sender = unique.trim_start_matches(':').replace('.', "_");
    let token = format!("murci{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let handle = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let Ok(request) = Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        handle,
        "org.freedesktop.portal.Request",
    ) else {
        return false;
    };
    let Ok(mut answers) = request.receive_signal("Response") else {
        return false;
    };

    let Ok(portal) = Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.OpenURI",
    ) else {
        return false;
    };
    let mut options: HashMap<&str, Value> = HashMap::new();
    options.insert("handle_token", token.as_str().into());
    // The point of the whole call: ask, rather than open with the default.
    options.insert("ask", true.into());
    // The parent window, which we cannot name to another process: an empty
    // handle means "no parent", and the chooser comes up on its own rather than
    // not at all.
    let call = portal.call::<_, _, OwnedObjectPath>(
        "OpenFile",
        &("", Fd::from(file.as_fd()), options),
    );
    if call.is_err() {
        return false;
    }

    // No timeout: a dialog waits for a person, and there is no length of time
    // after which it is safe to decide they are not coming and open the file
    // with something they did not choose. The thread is doing nothing else.
    let Some(answer) = answers.next() else {
        return false;
    };
    let Ok((response, _results)) = answer
        .body()
        .deserialize::<(u32, HashMap<String, OwnedValue>)>()
    else {
        return false;
    };
    // 0 chose an application, 1 is the user closing the dialog — both mean the
    // chooser was there. 2 is the portal ending it some other way, which is the
    // case the default opener is for.
    response != 2
}

/// Hand a URL to whatever the desktop opens URLs with — a browser, nearly
/// always. The same opener a file goes to: `xdg-open`, `open`, `start` all take
/// a URL exactly as they take a path.
pub fn open_url(actions: &Sender<Action>, url: String) {
    let actions = actions.clone();
    crate::workers::start("os", move || { let mut task = Work::new("Opening a link").start(&actions);
        hand_over(&mut task, &url, "open link");
    });
}

// ---------------------------------------------------------------------------
// The file clipboard.
//
// A path on the clipboard is not text, and no single format says "these files":
// GNOME reads `x-special/gnome-copied-files` (an operation word, then URIs),
// KDE reads `text/uri-list` and asks a separate `application/x-kde-cutselection`
// whether it was a cut, and a terminal wants the plain path. A selection is
// therefore *offered under all of them at once* — one payload per type, from one
// owner — which is what makes a copy here paste in Dolphin or Files, and a copy
// there paste in here.
//
// Offering several types is the reason the Wayland clipboard is driven in
// process (`wl-copy` can only ever offer one type per invocation): the owner has
// to stay alive to answer paste requests, so it lives on a thread of its own
// until another program takes the selection away.
// ---------------------------------------------------------------------------

#[cfg(not(any(windows, target_os = "macos")))]
const MIME: &str = "x-special/gnome-copied-files";
#[cfg(not(any(windows, target_os = "macos")))]
const URI_LIST: &str = "text/uri-list";
// Only the Linux clipboard speaks KDE's vocabulary.
#[cfg(target_os = "linux")]
const KDE_CUT: &str = "application/x-kde-cutselection";

///
/// The clipboard of whoever runs the tests is theirs: only the tests that are
/// asked for by name take it, and they do not come through here.
pub fn clipboard(actions: &Sender<Action>, op: ClipOp, paths: Vec<PathBuf>) {
    if cfg!(test) {
        return;
    }
    let actions = actions.clone();
    crate::workers::start("os", move || { let _task = crate::state::progress::Work::new("Files on the clipboard").start(&actions);
        let Some(first) = paths.first().cloned() else {
            return;
        };
        match op {
            ClipOp::Cut => put(&actions, true, paths),
            ClipOp::Copy => put(&actions, false, paths),
            // A paste goes somewhere, and somewhere is one folder.
            ClipOp::Paste => paste(&actions, first),
        }
    });
}

/// Paste into a document: the clipboard's files as their paths, one per line,
/// or the clipboard's text if it is holding text instead.
///
/// The files are asked about *first*, because that is the case egui cannot see.
/// It reads the clipboard as text — which is the right thing for text and the
/// only thing it does — and a file manager here offers `text/uri-list` and
/// nothing else, so `Ctrl+V` after copying a file in one arrives as no event at
/// all: not a paste, not even a key press, since the backend swallows the chord
/// on its way to a clipboard that has nothing to say. That is why this is a
/// command of ours on a chord of its own rather than a better answer to the
/// paste egui already handles.
///
/// Off the UI thread, like every other clipboard read: it is a round trip to
/// another process, sometimes two.
pub fn paste_into(actions: &Sender<Action>, view: crate::state::tab::TabId) {
    if cfg!(test) {
        return;
    }
    let actions = actions.clone();
    crate::workers::start("os", move || { let _task = crate::state::progress::Work::new("Reading the clipboard").start(&actions);
        let _ = actions.send(paste_into_action(view, read_clipboard()));
    });
}

/// What a paste into a document comes to. The other half of `plan_paste`, for
/// the other place a paste can land, and pure for the same reason.
fn paste_into_action(
    view: crate::state::tab::TabId,
    clipboard: Option<(bool, Vec<PathBuf>)>,
) -> Action {
    // Cut or copy makes no difference to a document: a path typed out is not
    // the file moving anywhere, and the cut stays on the clipboard for whoever
    // pastes it somewhere it does mean that.
    match clipboard.map(|(_, paths)| paths).unwrap_or_default() {
        // Nothing of ours on it: it is text, or it is nothing, and egui reads
        // text on every platform better than we would.
        paths if paths.is_empty() => Action::Clipboard(ClipOp::Paste),
        paths => Action::Edit {
            tab: view,
            op: crate::state::tab::EditOp::Paste(
                paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
        },
    }
}

fn put(actions: &Sender<Action>, cut: bool, paths: Vec<PathBuf>) {
    let verb = if cut { "cut" } else { "copy" };
    let what = match paths.as_slice() {
        [one] => one
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| one.display().to_string()),
        many => format!("{} items", many.len()),
    };
    let plain = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let _ = actions.send(match put_up(cut, paths, &plain) {
        Ok(()) => Action::Status(format!("{verb} {what}")),
        Err(why) => Action::Status(format!("{verb} {what} ({why})")),
    });
}

#[cfg(any(windows, target_os = "macos"))]
fn put_up(cut: bool, paths: Vec<PathBuf>, plain: &str) -> Result<(), String> {
    native::put_files(cut, &paths, plain).map_err(|err| format!("not on the clipboard: {err}"))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn put_up(cut: bool, paths: Vec<PathBuf>, plain: &str) -> Result<(), String> {
    let verb = if cut { "cut" } else { "copy" };
    let uris: Vec<String> = paths.iter().map(|p| crate::state::paths::file_url(p)).collect();
    let gnome = format!("{verb}\n{}", uris.join("\n"));
    // The uri-list spec is CRLF-separated, and Dolphin is written to it.
    let uri_list = uris.join("\r\n");
    // Remembered first: the fallback has to work even when no tool does.
    if let Ok(mut slot) = FALLBACK.lock() {
        *slot = Some((cut, paths));
    }
    match offer(cut, &gnome, &uri_list, plain) || write_clipboard(&gnome) {
        true => Ok(()),
        false => Err("editor only: no clipboard tool".into()),
    }
}

/// Own the Wayland selection ourselves, offering every type a file manager
/// might ask for. Returns whether we got it; the thread that serves the pastes
/// lives until another program takes the selection, and no more than one of
/// ours is ever wanted, which is exactly what taking it again does to the last.
#[cfg(target_os = "linux")]
fn offer(cut: bool, gnome: &str, uri_list: &str, plain: &str) -> bool {
    use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, ServeRequests, Source};

    if std::env::var_os("WAYLAND_DISPLAY").is_none() {
        return false;
    }
    let source = |mime: &str, text: &str| MimeSource {
        source: Source::Bytes(text.as_bytes().into()),
        mime_type: MimeType::Specific(mime.to_string()),
    };
    let sources = vec![
        source(MIME, gnome),
        source(URI_LIST, uri_list),
        source(KDE_CUT, if cut { "1" } else { "0" }),
        // A file on the clipboard is its path to anything that wanted text —
        // a terminal, another editor — as it is in every file manager.
        source("text/plain;charset=utf-8", plain),
        source("text/plain", plain),
    ];
    let (tx, rx) = crossbeam_channel::bounded(1);
    crate::workers::start("os", move || {
        let mut options = Options::new();
        options
            .foreground(true)
            .serve_requests(ServeRequests::Unlimited)
            // We name every type we offer; the extra text aliases would only
            // duplicate the two above.
            .omit_additional_text_mime_types(true);
        match options.prepare_copy_multi(sources) {
            Ok(prepared) => {
                let _ = tx.send(true);
                let _ = prepared.serve();
            }
            Err(_) => {
                let _ = tx.send(false);
            }
        }
    });
    rx.recv().unwrap_or(false)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn offer(_cut: bool, _gnome: &str, _uri_list: &str, _plain: &str) -> bool {
    false
}

/// What is on the Wayland selection, if it is files: the GNOME format when it
/// is offered, otherwise a uri-list plus KDE's separate word on whether it was
/// a cut.
#[cfg(target_os = "linux")]
fn wayland_read() -> Option<(bool, Vec<PathBuf>)> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};

    std::env::var_os("WAYLAND_DISPLAY")?;
    let read = |mime: &str| -> Option<String> {
        let (mut pipe, _) = get_contents(
            ClipboardType::Regular,
            Seat::Unspecified,
            MimeType::Specific(mime),
        )
        .ok()?;
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };
    if let Some(parsed) = read(MIME).as_deref().and_then(parse_copied_files) {
        return Some(parsed);
    }
    let paths = parse_uri_list(&read(URI_LIST)?);
    if paths.is_empty() {
        return None;
    }
    let cut = read(KDE_CUT).is_some_and(|flag| flag.trim().starts_with('1'));
    Some((cut, paths))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn wayland_read() -> Option<(bool, Vec<PathBuf>)> {
    None
}

#[cfg(not(any(windows, target_os = "macos")))]
fn write_clipboard(payload: &str) -> bool {
    use std::io::Write;
    let attempts: Vec<(&str, Vec<&str>)> = vec![
        ("wl-copy", vec!["--type", MIME]),
        (
            "xclip",
            vec!["-selection", "clipboard", "-t", MIME, "-i"],
        ),
        ("xsel", vec!["--clipboard", "--input"]),
    ];
    for (program, args) in attempts {
        let child = Command::new(program)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        let ok = child
            .stdin
            .as_mut()
            .map(|stdin| stdin.write_all(payload.as_bytes()).is_ok())
            .unwrap_or(false);
        // wl-copy forks and holds the selection; the others exit.
        let _ = child.wait();
        if ok {
            return true;
        }
    }
    false
}

/// Files as Explorer or Finder puts them there, or the names of some written as text.
#[cfg(any(windows, target_os = "macos"))]
fn read_clipboard() -> Option<(bool, Vec<PathBuf>)> {
    native::files().or_else(|| Some((false, paths_from_text(&native::text()?)?)))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_clipboard() -> Option<(bool, Vec<PathBuf>)> {
    if let Some(files) = wayland_read() {
        return Some(files);
    }
    // X11, or a Wayland compositor that will not hand out the selection: the
    // same two formats, through whichever tool is installed.
    let attempts: Vec<(&str, Vec<&str>, bool)> = vec![
        ("wl-paste", vec!["--no-newline", "--type", MIME], true),
        ("wl-paste", vec!["--no-newline", "--type", URI_LIST], false),
        ("xclip", vec!["-selection", "clipboard", "-t", MIME, "-o"], true),
        (
            "xclip",
            vec!["-selection", "clipboard", "-t", URI_LIST, "-o"],
            false,
        ),
        ("xsel", vec!["--clipboard", "--output"], true),
    ];
    for (program, args, gnome) in attempts {
        let Ok(output) = Command::new(program)
            .args(&args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        if gnome {
            if let Some(parsed) = parse_copied_files(&text) {
                return Some(parsed);
            }
            continue;
        }
        let paths = parse_uri_list(&text);
        if !paths.is_empty() {
            // A bare uri-list says nothing about cut or copy, and guessing
            // "cut" is guessing that the user's file should be moved.
            return Some((false, paths));
        }
    }
    // Nothing put the selection up as files. Plain text still can be one — a
    // path copied out of a terminal, a list of them out of a note — so it is
    // read as files when every line of it is one.
    if let Some(paths) = read_text_clipboard().as_deref().and_then(paths_from_text) {
        // Text carries no operation word. If it is exactly what we put up, we
        // know whether it was a cut; anything else is a copy, which is the
        // answer that cannot move somebody's file on a guess.
        let cut = FALLBACK
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .is_some_and(|(cut, ours)| cut && ours == paths);
        return Some((cut, paths));
    }
    FALLBACK.lock().ok().and_then(|slot| slot.clone())
}

/// Text on the clipboard read as a file selection: one path per line, and only
/// when *every* line of it is a path that is there on disk. One line that is
/// not sinks the whole read — half a paste is worse than none, and text nobody
/// meant as files is exactly what has a path in it by accident.
///
/// A line is taken literally, as the path it looks like, except when it is a
/// `file://` URI; percent-decoding a plain path would turn a file honestly
/// named `100%20` into one that does not exist. Relative paths are not paths
/// here: what they would be relative to is this process's working directory,
/// which is not anywhere the user is. Blank lines are skipped, so the trailing
/// newline every copy of a line comes with is not a failure.
fn paths_from_text(text: &str) -> Option<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let path = if line.starts_with("file://") {
            uri_to_path(line)?
        } else {
            PathBuf::from(line)
        };
        if !path.is_absolute() {
            return None;
        }
        // `symlink_metadata`, not `exists`: a symlink whose target is gone is
        // still an entry a file manager copies or moves.
        if std::fs::symlink_metadata(&path).is_err() {
            return None;
        }
        paths.push(path);
    }
    (!paths.is_empty()).then_some(paths)
}

/// Whatever the clipboard holds as text, through the compositor first and a
/// tool after — the same order, and the same tools, as the file formats.
#[cfg(not(any(windows, target_os = "macos")))]
fn read_text_clipboard() -> Option<String> {
    if let Some(text) = wayland_text() {
        return Some(text);
    }
    let attempts: Vec<(&str, Vec<&str>)> = vec![
        ("wl-paste", vec!["--no-newline"]),
        ("xclip", vec!["-selection", "clipboard", "-o"]),
        ("xsel", vec!["--clipboard", "--output"]),
    ];
    for (program, args) in attempts {
        let Ok(output) = Command::new(program)
            .args(&args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        if !text.trim().is_empty() {
            return Some(text);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn wayland_text() -> Option<String> {
    use std::io::Read;
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};

    std::env::var_os("WAYLAND_DISPLAY")?;
    let (mut pipe, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text)
        .ok()?;
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn wayland_text() -> Option<String> {
    None
}

/// A `text/uri-list`: one URI per line, `#` comments, CRLF or LF.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
fn parse_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(uri_to_path)
        .collect()
}

/// `"copy\nfile:///a\nfile:///b"` -> the operation and the paths.
#[cfg(any(not(any(windows, target_os = "macos")), test))]
fn parse_copied_files(text: &str) -> Option<(bool, Vec<PathBuf>)> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let verb = lines.next()?.trim().to_lowercase();
    let cut = match verb.as_str() {
        "cut" => true,
        "copy" => false,
        _ => return None,
    };
    let paths: Vec<PathBuf> = lines.filter_map(|line| uri_to_path(line.trim())).collect();
    if paths.is_empty() {
        return None;
    }
    Some((cut, paths))
}

pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    match uri.starts_with('/') {
        true => crate::state::paths::unescape(uri).map(PathBuf::from),
        false => crate::state::paths::of_uri(uri),
    }
}

/// Paste into a folder: the clipboard says copy or move, we ask the fs worker
/// to perform it so file IO stays in the one place that does file IO.
///
/// Landing on a name that is taken is a question, not a decision: this thread
/// is allowed to look at the filesystem, so it sorts the paste into the part
/// that can just happen and the part the user has to answer for.
fn paste(actions: &Sender<Action>, target: PathBuf) {
    let dir = container(&target);
    for action in plan_paste(read_clipboard(), &dir) {
        let _ = actions.send(action);
    }
}

/// A cut has been pasted, so it is spent, exactly as in a file manager — but
/// only the one that was pasted: a newer cut taken meanwhile stays.
pub fn spend_cut(pasted: Vec<PathBuf>) {
    crate::workers::start("os", move || {
        #[cfg(any(windows, target_os = "macos"))]
        native::spend(&pasted);
        #[cfg(not(any(windows, target_os = "macos")))]
        if let Ok(mut slot) = FALLBACK.lock()
            && slot
                .as_ref()
                .is_some_and(|(cut, ours)| *cut && ours.iter().any(|path| pasted.contains(path)))
        {
            *slot = None;
        }
    });
}

/// What a paste into `dir` comes to, as the actions it produces: the part that
/// can just happen, the part the user has to answer for, and what to say about
/// it. A pure decision over what the clipboard turned out to hold — the one
/// place that decides what "paste here" means, and the one thing worth testing
/// about it.
///
/// Reads the filesystem (is this a folder, is that name taken) and so belongs
/// on this thread, never the UI one.
fn plan_paste(clipboard: Option<(bool, Vec<PathBuf>)>, dir: &Path) -> Vec<Action> {
    // Text, or nothing: whatever is on the clipboard, it is not files, and a
    // folder is not a place to put text.
    let Some((cut, paths)) = clipboard else {
        return vec![Action::Status("clipboard has no files".into())];
    };
    let mut out: Vec<Action> = Vec::new();
    let mut ready: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut conflicts: Vec<Landing> = Vec::new();
    for from in paths {
        let Some(name) = from.file_name() else { continue };
        let to = dir.join(name);
        // A folder cannot be pasted into itself, and would copy forever trying.
        if from.is_dir() && dir.starts_with(&from) {
            out.push(Action::Error(format!(
                "cannot paste {} into itself",
                from.display()
            )));
            continue;
        }
        // By another of these as much as by what is there already.
        let taken = |path: &Path, ready: &[(PathBuf, PathBuf)], conflicts: &[Landing]| {
            std::fs::symlink_metadata(path).is_ok()
                || ready.iter().any(|(_, to)| to == path)
                || conflicts.iter().any(|landing| landing.free == path)
        };
        if to == from || from.parent().is_some_and(|folder| crate::disk::is_one(folder, dir)) {
            // Pasting where it already is, under whatever name of its folder.
            // Moving it there is nothing at all; copying it there is the
            // duplicate the user asked for.
            if !cut {
                let free = free_name(&to, |path| taken(path, &ready, &conflicts));
                ready.push((from, free));
            }
            continue;
        }
        if taken(&to, &ready, &conflicts) {
            let free = free_name(&to, |path| taken(path, &ready, &conflicts));
            conflicts.push(Landing { from, to, free });
        } else {
            ready.push((from, to));
        }
    }
    match ready.is_empty() && conflicts.is_empty() {
        true => out.push(Action::Status(format!("pasted 0 into {}", dir.display()))),
        false => out.push(Action::PastePaths {
            cut,
            items: ready,
            conflicts,
            confirmed: false,
        }),
    }
    out
}

/// The first name beside `path` that nothing is using: `notes.txt` ->
/// `notes copy.txt` -> `notes copy copy.txt`, so a paste that keeps both keeps
/// the extension and never lands on a third file.
fn free_name(path: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for _ in 0..1000 {
        name = crate::state::suggest_copy_name(&name);
        let candidate = dir.join(&name);
        if !taken(&candidate) {
            return candidate;
        }
    }
    dir.join(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cutting files in a test leaves alone what the user copied: the thread
    /// that would take the clipboard never starts, so nobody keeps the channel.
    #[test]
    fn a_test_never_takes_the_clipboard() {
        let (actions, heard) = crossbeam_channel::unbounded();
        for op in [ClipOp::Cut, ClipOp::Copy, ClipOp::Paste] {
            clipboard(&actions, op, vec!["/pears/green.txt".into()]);
        }
        paste_into(&actions, crate::state::tab::TabId(0));
        drop(actions);
        assert!(matches!(heard.try_recv(), Err(crossbeam_channel::TryRecvError::Disconnected)));
    }

    /// A file made goes beside the one it is of, under a name nothing has, and
    /// a tool that fails takes back what it had made of it.
    #[cfg(unix)]
    #[test]
    fn a_tool_makes_a_file_of_its_own() {
        let dir = crate::testing::temp_path("tool");
        let source = dir.join("-a b");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("f"), "x").unwrap();
        let tool = |script: &str| Tool { name: "t".into(), argv: ["sh", "-c", script, "sh", "{new.out}", "{name}"].map(String::from).to_vec(), ..Tool::default() };
        let run = |tool: &Tool| use_tool(tool, &source, &AtomicBool::new(false));

        let lists = tool("ls -- \"$2\" > \"$1\"");
        assert_eq!((run(&lists), run(&lists)), (Ok(()), Ok(())));
        for made in ["-a b.out", "-a b copy.out"] {
            assert_eq!(std::fs::read_to_string(dir.join(made)).unwrap(), "f\n", "{made}");
        }
        assert!(run(&tool("echo > \"$1\"; exit 3")).unwrap_err().contains('3'));
        assert!(run(&Tool { argv: vec!["no-such-program".into()], ..Tool::default() }).unwrap_err().contains("not installed"));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);

        let settings = crate::user::settings::Settings::default();
        let zips = settings.tools_here().find(|tool| tool.name == "Make Zip").unwrap();
        // Where there is one: a Linux may come without.
        if program::on_path("zip").is_some() {
            assert_eq!(run(zips), Ok(()));
            assert!(std::fs::read(dir.join("-a b.zip")).unwrap().starts_with(b"PK"));
        }
        crate::workers::delete::dir_all(&dir).unwrap();
    }

    /// The folder is named, not merely inherited: a terminal that hands the
    /// request to one already running forks the shell over there, where our
    /// working directory means nothing.
    #[test]
    fn a_terminal_is_told_where_to_start() {
        let folder = Path::new("/tmp/some project");
        assert_eq!(
            where_it_starts("konsole", folder),
            ["--workdir", "/tmp/some project"]
        );
        assert_eq!(
            where_it_starts("gnome-terminal", folder),
            ["--working-directory", "/tmp/some project"]
        );
        assert_eq!(where_it_starts("kitty", folder), ["--directory", "/tmp/some project"]);
        assert_eq!(where_it_starts("wezterm", folder), ["start", "--cwd", "/tmp/some project"]);
        // No flag invented for one we do not know: it would start, print a
        // usage message and exit, which looks like the menu doing nothing.
        assert!(where_it_starts("xterm", folder).is_empty());
        assert!(where_it_starts("some-terminal-nobody-here-has", folder).is_empty());
    }

    /// `x-terminal-emulator` is not a terminal, it is a symlink to one — and
    /// which one decides how it is asked.
    #[test]
    fn the_system_alternative_is_asked_as_what_it_points_at() {
        let dir = crate::testing::temp_root().join(format!("te-term-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("konsole"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.join("konsole"), dir.join("x-terminal-emulator")).unwrap();
        #[cfg(unix)]
        assert_eq!(
            where_it_starts(&dir.join("x-terminal-emulator").to_string_lossy(), Path::new("/tmp")),
            ["--workdir", "/tmp"]
        );
        let _ = crate::workers::delete::dir_all(&dir);
    }

    #[test]
    fn reads_what_a_file_manager_writes() {
        let (cut, paths) =
            parse_copied_files("cut\nfile:///tmp/a%20b.txt\nfile:///tmp/c.txt").unwrap();
        assert!(cut);
        assert_eq!(
            paths,
            [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/c.txt")]
        );

        let (cut, paths) = parse_copied_files("copy\nfile:///tmp/x").unwrap();
        assert!(!cut);
        assert_eq!(paths, [PathBuf::from("/tmp/x")]);

        // Plain text on the clipboard is not a file selection.
        assert!(parse_copied_files("hello\nworld").is_none());
        assert!(parse_copied_files("copy\n").is_none());
    }

    #[test]
    fn reads_the_uri_list_kde_writes() {
        let paths = parse_uri_list("# comment\r\nfile:///tmp/a%20b.txt\r\nfile:///tmp/c\r\n");
        assert_eq!(
            paths,
            [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/tmp/c")]
        );
        assert!(parse_uri_list("").is_empty());
    }

    #[test]
    fn writes_uris_a_file_manager_can_decode() {
        assert_eq!(crate::state::paths::file_url(Path::new("/tmp/a b.txt")), "file:///tmp/a%20b.txt");
        assert_eq!(crate::state::paths::file_url(Path::new("/tmp/é")), "file:///tmp/%C3%A9");
        // What we write is what we read.
        let path = PathBuf::from("/tmp/a b/#odd&name.txt");
        assert_eq!(uri_to_path(&crate::state::paths::file_url(&path)), Some(path));
    }

    /// Text is a file selection only when all of it is: one bad line and the
    /// paste does not happen, because the user copied something else.
    #[test]
    fn text_is_files_only_when_every_line_is_one() {
        let dir = crate::testing::temp_root().join(format!("te-clip-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a b.txt"), "").unwrap();
        let a = dir.join("a b.txt");
        let sub = dir.join("sub");

        // A file and a folder, one per line, with the trailing newline a copy
        // of a line comes with.
        let text = format!("{}\n{}\n", a.display(), sub.display());
        assert_eq!(paths_from_text(&text), Some(vec![a.clone(), sub.clone()]));
        // A URI among them is decoded; a plain path never is.
        assert_eq!(
            paths_from_text(&format!("{}\n{}", crate::state::paths::file_url(&a), sub.display())),
            Some(vec![a.clone(), sub.clone()])
        );

        // One line that is not a path we can see, and nothing is pasted.
        assert!(paths_from_text(&format!("{}\nhello world", a.display())).is_none());
        assert!(paths_from_text(&format!("{}\n{}/gone", a.display(), dir.display())).is_none());
        // Relative is not a path here: it would mean our working directory.
        assert!(paths_from_text("src/main.rs").is_none());
        // Ordinary prose that happens to look like nothing at all.
        assert!(paths_from_text("").is_none());
        assert!(paths_from_text("\n \n").is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Every way a cut or a copy can reach a paste, from every place one can
    /// start: the desktop's file manager, this editor's sidebar, and its text.
    ///
    /// The clipboard is the one thing all three share, and what it holds is the
    /// whole of what a paste has to go on — files with a cut/copy flag, or
    /// something that is not files at all. So the matrix is that value against
    /// the two places a paste can land, and it is driven here rather than
    /// through the desktop: a test that actually cut and pasted would be a test
    /// that clobbers whatever the person running it had copied.
    ///
    /// The three sources differ only in what they leave behind:
    ///   - a file manager: files, cut or copied, and no text at all
    ///   - the sidebar: the same, since `put` writes the same formats
    ///   - the editor: text, which is no files
    #[test]
    fn every_cut_copy_and_paste_between_the_desktop_the_sidebar_and_the_text() {
        let root = crate::testing::temp_root().join(format!("te-paste-{}", std::process::id()));
        let dir = root.join("into");
        let other = root.join("from");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let file = other.join("a.rs");
        std::fs::write(&file, "").unwrap();
        let folder = other.join("sub");
        std::fs::create_dir_all(&folder).unwrap();

        // What each source leaves on the clipboard.
        let file_manager_cut = Some((true, vec![file.clone()]));
        let file_manager_copy = Some((false, vec![file.clone()]));
        // The sidebar's cut and copy are the same two: `put` writes the same
        // formats a file manager does, which is why they interchange at all.
        let sidebar_cut = file_manager_cut.clone();
        let sidebar_copy = file_manager_copy.clone();
        // And the editor leaves text, which is no files.
        let editor_text: Option<(bool, Vec<PathBuf>)> = None;

        let view = crate::state::tab::TabId(1);
        let moves = |actions: &[Action], cut: bool, to: &Path| {
            actions.iter().any(|action| {
                matches!(action, Action::PastePaths { cut: c, items, confirmed: false, .. }
                    if *c == cut && items.iter().any(|(_, landing)| landing == to))
            })
        };
        let says = |actions: &[Action], what: &str| {
            actions.iter().any(|action| {
                matches!(action, Action::Status(msg) if msg.contains(what))
            })
        };
        let typed = |action: &Action| match action {
            Action::Edit { op: crate::state::tab::EditOp::Paste(text), .. } => Some(text.clone()),
            _ => None,
        };

        // ---- into the sidebar ------------------------------------------
        // A cut moves, a copy copies, and both land under the folder pasted
        // into. The difference is one flag, which is what the fs worker reads
        // to decide between a rename and a copy.
        for (from, cut) in [(&file_manager_cut, true), (&sidebar_cut, true)] {
            let actions = plan_paste(from.clone(), &dir);
            assert!(moves(&actions, cut, &dir.join("a.rs")));
        }
        for from in [&file_manager_copy, &sidebar_copy] {
            let actions = plan_paste(from.clone(), &dir);
            assert!(moves(&actions, false, &dir.join("a.rs")));
        }
        // Text in the sidebar is nothing to paste: a folder is not a place to
        // put a sentence, and saying so beats doing nothing.
        let actions = plan_paste(editor_text.clone(), &dir);
        assert!(says(&actions, "clipboard has no files"));
        assert!(!actions.iter().any(|a| matches!(a, Action::PastePaths { .. })));

        // ---- into the sidebar, where it already is ---------------------
        // A file cut and pasted into the folder it is in has not moved, so
        // nothing happens; copied there it is the duplicate that was asked for,
        // beside itself under a free name.
        let actions = plan_paste(file_manager_cut.clone(), &other);
        assert!(!actions.iter().any(|a| matches!(a, Action::PastePaths { .. })));
        assert!(says(&actions, "pasted 0"));
        let actions = plan_paste(file_manager_copy.clone(), &other);
        assert!(moves(&actions, false, &other.join("a copy.rs")));

        // A name already taken is a question, never an overwrite.
        std::fs::write(dir.join("a.rs"), "").unwrap();
        let actions = plan_paste(file_manager_copy.clone(), &dir);
        assert!(actions.iter().any(|a| matches!(a, Action::PastePaths { items, conflicts, .. }
            if items.is_empty() && conflicts.len() == 1)));
        crate::workers::delete::file(&dir.join("a.rs")).unwrap();

        // Where it already is, by another name for the folder.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&other, root.join("linked")).unwrap();
            let by_link = Some((false, vec![root.join("linked/a.rs")]));
            assert!(moves(&plan_paste(by_link, &other), false, &other.join("a copy.rs")));
            let cut = Some((true, vec![root.join("linked/a.rs")]));
            assert!(!plan_paste(cut, &other).iter().any(|a| matches!(a, Action::PastePaths { .. })));
        }

        // Nor do two of one name land on each other.
        let twins = vec![folder.join("a.rs"), other.join("a.rs")];
        let actions = plan_paste(Some((true, twins)), &dir);
        assert!(actions.iter().any(|a| matches!(a, Action::PastePaths { items, conflicts, .. }
            if items.len() == 1 && conflicts.len() == 1 && conflicts[0].free == dir.join("a copy.rs"))));

        // And a folder cannot be pasted inside itself, however it got there.
        let inside = folder.join("deeper");
        std::fs::create_dir_all(&inside).unwrap();
        let actions = plan_paste(Some((false, vec![folder.clone()])), &inside);
        assert!(actions.iter().any(|a| matches!(a, Action::Error(_))));
        assert!(!actions.iter().any(|a| matches!(a, Action::PastePaths { .. })));

        // ---- into the text ---------------------------------------------
        // Files become their paths, one per line, whether they were cut or
        // copied and whoever cut them: a path typed into a document is not the
        // file moving anywhere, so the cut stays on the clipboard for a paste
        // that does mean that.
        for from in [&file_manager_cut, &file_manager_copy, &sidebar_cut, &sidebar_copy] {
            let action = paste_into_action(view, from.clone());
            assert_eq!(typed(&action).as_deref(), Some(file.display().to_string().as_str()));
        }
        let two = Some((false, vec![file.clone(), folder.clone()]));
        assert_eq!(
            typed(&paste_into_action(view, two)).as_deref(),
            Some(format!("{}\n{}", file.display(), folder.display()).as_str())
        );
        // Text in the text is the ordinary paste, and it goes back to the
        // backend: it reads text on every platform, and ours reads files.
        assert!(matches!(
            paste_into_action(view, editor_text),
            Action::Clipboard(ClipOp::Paste)
        ));

        crate::workers::delete::dir_all(&root).ok();
    }

    /// Every way something reaches the clipboard, against every place it can
    /// be pasted — through the *real* clipboard, so what is asserted is what a
    /// file manager and this editor actually put there.
    ///
    /// | on the clipboard              | pasted in the text      | pasted in the sidebar |
    /// |------------------------------|-------------------------|-----------------------|
    /// | file manager: copy (gnome)   | the paths, one per line | copied there          |
    /// | file manager: cut (gnome)    | the paths               | moved there           |
    /// | file manager: copy (uri-list)| the paths               | copied there          |
    /// | file manager: cut (uri-list + kde flag) | the paths    | moved there           |
    /// | sidebar: copy                | the paths               | copied there          |
    /// | sidebar: cut                 | the paths               | moved there           |
    /// | editor: text that is not a path | the text (the backend's own paste) | nothing, and it says so |
    /// | editor: a path, as text, that exists | the path        | copied there          |
    /// | editor: a path, as text, that does not | the text      | nothing, and it says so |
    /// | nothing at all               | nothing                 | nothing, and it says so |
    ///
    /// The two rules the table is built on: a *word* is needed to move
    /// somebody's file — a list of files with no cut/copy in it is a copy,
    /// never a move — and text is a file selection only when what it names is
    /// on the disk, so a sentence mentioning `/usr/bin` is a sentence.
    ///
    /// Needs a running Wayland compositor and takes the clipboard while it
    /// runs, so it is `#[ignore]`d: `cargo test` and `make check` never touch
    /// the clipboard. Run it with `make clipboard` — after re-patching
    /// `vendor/egui-winit`, or whenever this is what you are changing. It puts
    /// back whatever *text* was on the clipboard when it started; a file
    /// selection it cannot put back, so copy the files again afterwards.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn every_source_and_every_paste_through_the_real_clipboard() {
        let was = Command::new("wl-paste")
            .args(["--no-newline"])
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned());

        let dir = crate::testing::temp_root();
        // Real files: one of the readings asks the disk, because text that
        // looks like a path is only a selection when the path is there.
        let file = dir.join("what-the-clipboard-test-copied.rs");
        let other = dir.join("what-the-clipboard-test-copied-too.rs");
        std::fs::write(&file, "").unwrap();
        std::fs::write(&other, "").unwrap();
        let missing = dir.join("no-such-file-of-the-clipboard-test.rs");
        let uri = |path: &Path| format!("file://{}", path.display());

        // Offer an arbitrary set of types, which is what a file manager does
        // and what `wl-copy` cannot: it serves one type per invocation, and a
        // cut in Dolphin is a `text/uri-list` *and* a flag beside it.
        let offer_types = |sources: Vec<(&'static str, String)>| {
            use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, ServeRequests, Source};
            let mut options = Options::new();
            options.serve_requests(ServeRequests::Unlimited);
            options
                .copy_multi(
                    sources
                        .into_iter()
                        .map(|(mime, text)| MimeSource {
                            source: Source::Bytes(text.into_bytes().into()),
                            mime_type: MimeType::Specific(mime.to_string()),
                        })
                        .collect(),
                )
                .expect("offer to the compositor");
        };
        let types = || {
            String::from_utf8_lossy(
                &Command::new("wl-paste")
                    .arg("--list-types")
                    .output()
                    .expect("wl-paste")
                    .stdout,
            )
            .into_owned()
        };
        // A copy is a handshake with another process, so wait for the
        // compositor to be serving *what we just put there* — not merely for
        // the type to be listed. A clipboard manager (Klipper here) takes the
        // selection and re-offers it, so the types can be right while the
        // content is still the last thing copied.
        let settled = |mime: &str, payload: &str| {
            for _ in 0..60 {
                let out = Command::new("wl-paste")
                    .args(["--no-newline", "--type", mime])
                    .output();
                if let Ok(out) = out
                    && out.status.success()
                    && String::from_utf8_lossy(&out.stdout).trim() == payload.trim()
                {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            false
        };
        // What the editor remembers of its own last cut answers
        // `read_clipboard` when the desktop will not — and that is exactly
        // what must not be answering here. Every read below is the desktop's.
        let forget_ours = || {
            if let Ok(mut slot) = FALLBACK.lock() {
                *slot = None;
            }
        };

        let view = crate::state::tab::TabId(1);
        let typed = |action: &Action| match action {
            Action::Edit { op: crate::state::tab::EditOp::Paste(text), .. } => Some(text.clone()),
            _ => None,
        };
        // What a paste into a folder came to, as the one word that matters.
        let into_folder = |plan: &[Action]| -> &'static str {
            for action in plan {
                match action {
                    Action::PastePaths { cut: true, .. } => return "moved",
                    Action::PastePaths { cut: false, .. } => return "copied",
                    _ => {}
                }
            }
            match plan.iter().any(|action| matches!(
                action,
                Action::Status(msg) if msg.contains("clipboard has no files")
            )) {
                true => "no files",
                false => "nothing",
            }
        };

        // ---- the table -------------------------------------------------
        // Each row: what put it there, what the desktop should then be
        // holding, what a paste into a folder does, and what a paste into a
        // document types. `None` for the last means the backend's own paste,
        // which is the one that carries text.
        type Setup<'a> = Box<dyn Fn() + 'a>;
        type Row<'a> = (
            &'a str,
            Setup<'a>,
            (&'a str, String),
            Option<Vec<PathBuf>>,
            &'a str,
            Option<String>,
        );
        let gnome = |word: &str, path: &Path| format!("{word}\n{}", uri(path));
        let rows: Vec<Row<'_>> = vec![
            (
                "file manager: copy (gnome)",
                Box::new(|| offer_types(vec![(MIME, gnome("copy", &file))])),
                (MIME, gnome("copy", &file)),
                Some(vec![file.clone()]),
                "copied",
                Some(file.display().to_string()),
            ),
            (
                "file manager: cut (gnome)",
                Box::new(|| offer_types(vec![(MIME, gnome("cut", &file))])),
                (MIME, gnome("cut", &file)),
                Some(vec![file.clone()]),
                "moved",
                Some(file.display().to_string()),
            ),
            (
                "file manager: copy (bare uri-list, two files)",
                Box::new(|| {
                    offer_types(vec![(
                        URI_LIST,
                        format!("{}\r\n{}\r\n", uri(&file), uri(&other)),
                    )])
                }),
                (URI_LIST, format!("{}\r\n{}", uri(&file), uri(&other))),
                Some(vec![file.clone(), other.clone()]),
                "copied",
                Some(format!("{}\n{}", file.display(), other.display())),
            ),
            (
                "file manager: cut (uri-list and the kde flag)",
                Box::new(|| {
                    offer_types(vec![
                        (URI_LIST, format!("{}\r\n", uri(&file))),
                        (KDE_CUT, "1".into()),
                    ])
                }),
                (KDE_CUT, "1".into()),
                Some(vec![file.clone()]),
                "moved",
                Some(file.display().to_string()),
            ),
            (
                "editor: text that is not a path",
                Box::new(|| offer_types(vec![("text/plain", "just something written".into())])),
                ("text/plain", "just something written".into()),
                None,
                "no files",
                None,
            ),
            (
                "editor: a path, as text, that exists",
                Box::new(|| offer_types(vec![("text/plain", file.display().to_string())])),
                ("text/plain", file.display().to_string()),
                Some(vec![file.clone()]),
                "copied",
                Some(file.display().to_string()),
            ),
            (
                "editor: a path, as text, that does not exist",
                Box::new(|| offer_types(vec![("text/plain", missing.display().to_string())])),
                ("text/plain", missing.display().to_string()),
                None,
                "no files",
                None,
            ),
        ];

        for (what, put_it_there, (mime, payload), held, folder, document) in rows {
            put_it_there();
            assert!(
                settled(mime, &payload),
                "{what}: the compositor never served it back"
            );
            forget_ours();
            let read = read_clipboard();
            assert_eq!(
                read.as_ref().map(|(_, paths)| paths.clone()),
                held,
                "{what}: read back wrong"
            );
            assert_eq!(
                into_folder(&plan_paste(read.clone(), &dir.join("into"))),
                folder,
                "{what}: pasted into a folder wrongly"
            );
            assert_eq!(
                typed(&paste_into_action(view, read.clone())),
                document,
                "{what}: pasted into a document wrongly"
            );
            if document.is_none() {
                assert!(
                    matches!(
                        paste_into_action(view, read),
                        Action::Clipboard(ClipOp::Paste)
                    ),
                    "{what}: the text was not left to the backend's own paste"
                );
            }
        }

        // ---- and what this editor's own sidebar leaves -----------------
        // Not in the table because it is `put` that has to be exercised: our
        // copy must look to a file manager exactly like a file manager's, or
        // the two would not interchange at all.
        let (tx, _rx) = crossbeam_channel::unbounded();
        for cut in [false, true] {
            put(&tx, cut, vec![file.clone()]);
            assert!(
                settled(URI_LIST, &uri(&file)),
                "our own offer never reached the compositor"
            );
            let types = types();
            for mime in [MIME, URI_LIST, KDE_CUT, "text/plain"] {
                assert!(types.lines().any(|l| l.trim() == mime), "no {mime} in {types}");
            }
            forget_ours();
            let read = read_clipboard();
            assert_eq!(read, Some((cut, vec![file.clone()])), "our own cut/copy");
            assert_eq!(
                into_folder(&plan_paste(read.clone(), &dir.join("into"))),
                if cut { "moved" } else { "copied" }
            );
            assert_eq!(
                typed(&paste_into_action(view, read)).as_deref(),
                Some(file.display().to_string().as_str())
            );
        }

        // ---- nothing at all --------------------------------------------
        // Not from here: this desktop runs a clipboard manager, and clearing
        // the selection is undone by it within the second — Klipper's whole
        // job is that the clipboard is never empty. What an empty clipboard
        // comes to is the pure test above, where `None` can simply be handed
        // to both destinations.

        if let Some(text) = was {
            offer_types(vec![("text/plain", text)]);
        }
        crate::workers::delete::file(&file).ok();
        crate::workers::delete::file(&other).ok();
    }
}
