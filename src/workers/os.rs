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
use std::sync::Mutex;

use crossbeam_channel::Sender;

use crate::state::action::{Action, ClipOp};

/// What a file cut/copy put on the clipboard, remembered in case the desktop
/// has no clipboard tool we can drive (or we cannot read back what we wrote).
static FALLBACK: Mutex<Option<(bool, Vec<PathBuf>)>> = Mutex::new(None);

/// Run a detached command, reporting only failure to *start* it. Whether the
/// file manager then liked the path is its business, not ours.
fn spawn(actions: &Sender<Action>, mut command: Command, what: &str) -> bool {
    let result = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match result {
        Ok(_) => true,
        Err(err) => {
            let _ = actions.send(Action::Error(format!("{what}: {err}")));
            false
        }
    }
}

/// The first of several commands that starts. Desktops disagree about which
/// terminal, which opener and which clipboard tool exist.
fn spawn_first(actions: &Sender<Action>, candidates: Vec<Command>, what: &str) {
    for mut command in candidates {
        if command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return;
        }
    }
    let _ = actions.send(Action::Error(format!("{what}: nothing to run it with")));
}

fn opener(path: &Path) -> Command {
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    } else {
        Command::new("xdg-open")
    };
    command.arg(path);
    command
}

/// Show paths in the desktop's file manager: the containing folder for a file,
/// the folder itself for a folder. Where the platform can select the items as
/// well, it does — and where it can only select one, the first wins.
pub fn reveal(actions: &Sender<Action>, paths: Vec<PathBuf>) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let Some(path) = paths.first().cloned() else {
            return;
        };
        // A folder is revealed by opening it. Selecting it in the folder above
        // would answer a question nobody asked: the user pointed at the folder
        // because they want to see what is inside it.
        if path.is_dir() {
            spawn(&actions, opener(&path), "reveal");
            return;
        }
        if cfg!(target_os = "macos") {
            let mut c = Command::new("open");
            c.arg("-R");
            c.args(paths.iter().map(|p| p.as_os_str()));
            spawn(&actions, c, "reveal");
            return;
        }
        if cfg!(windows) {
            let mut c = Command::new("explorer");
            c.arg(format!("/select,{}", path.display()));
            spawn(&actions, c, "reveal");
            return;
        }
        // Freedesktop: ask the file manager to show and select the items, and
        // fall back to simply opening the folder when no one answers.
        let uris = paths
            .iter()
            .map(|p| format!("file://{}", p.display()))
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
        let folder = container(&path);
        spawn(&actions, opener(&folder), "reveal");
    });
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
    std::thread::spawn(move || {
        for path in paths {
            if !path.is_dir() {
                spawn(&actions, opener(&path), "open");
                continue;
            }
            let mut candidates: Vec<Command> = Vec::new();
            let mut add = |program: &str, args: &[&str]| {
                let mut c = Command::new(program);
                c.args(args);
                c.current_dir(&path);
                candidates.push(c);
            };
            if let Some(term) = std::env::var_os("TERMINAL") {
                add(&term.to_string_lossy(), &[]);
            }
            for term in [
                "x-terminal-emulator",
                "kgx",
                "gnome-terminal",
                "konsole",
                "xfce4-terminal",
                "alacritty",
                "kitty",
                "foot",
                "wezterm",
                "xterm",
            ] {
                add(term, &[]);
            }
            spawn_first(&actions, candidates, "open terminal");
        }
    });
}

/// Hand a URL to whatever the desktop opens URLs with — a browser, nearly
/// always. The same opener a file goes to: `xdg-open`, `open`, `start` all take
/// a URL exactly as they take a path.
pub fn open_url(actions: &Sender<Action>, url: String) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let mut command = if cfg!(target_os = "macos") {
            Command::new("open")
        } else if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "start", ""]);
            c
        } else {
            Command::new("xdg-open")
        };
        command.arg(&url);
        spawn(&actions, command, "open link");
    });
}

/// A second instance of this editor, showing a path.
pub fn new_window(actions: &Sender<Action>, path: Option<PathBuf>) {
    let actions = actions.clone();
    std::thread::spawn(move || {
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => {
                let _ = actions.send(Action::Error(format!("new window: {err}")));
                return;
            }
        };
        let mut command = Command::new(exe);
        if let Some(path) = path {
            command.arg(path);
        }
        spawn(&actions, command, "new window");
    });
}

// ---------------------------------------------------------------------------
// The file clipboard.
//
// A path on the clipboard is not text: file managers exchange it as
// `x-special/gnome-copied-files`, whose payload is an operation word followed
// by URIs. Writing that format is what makes a copy here paste in Files or
// Dolphin, and reading it is what makes a copy *there* paste in here.
// ---------------------------------------------------------------------------

const MIME: &str = "x-special/gnome-copied-files";

pub fn clipboard(actions: &Sender<Action>, op: ClipOp, paths: Vec<PathBuf>) {
    let actions = actions.clone();
    std::thread::spawn(move || {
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

fn put(actions: &Sender<Action>, cut: bool, paths: Vec<PathBuf>) {
    let verb = if cut { "cut" } else { "copy" };
    let mut payload = String::from(verb);
    for path in &paths {
        payload.push_str(&format!("\nfile://{}", path.display()));
    }
    // Remembered first: the fallback has to work even when no tool does.
    if let Ok(mut slot) = FALLBACK.lock() {
        *slot = Some((cut, paths.clone()));
    }
    let wrote = write_clipboard(&payload);
    let what = match paths.as_slice() {
        [one] => one
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| one.display().to_string()),
        many => format!("{} items", many.len()),
    };
    let _ = actions.send(Action::Status(if wrote {
        format!("{verb} {what}")
    } else {
        format!("{verb} {what} (editor only: no clipboard tool)")
    }));
}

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

fn read_clipboard() -> Option<(bool, Vec<PathBuf>)> {
    let attempts: Vec<(&str, Vec<&str>)> = vec![
        ("wl-paste", vec!["--no-newline", "--type", MIME]),
        ("xclip", vec!["-selection", "clipboard", "-t", MIME, "-o"]),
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
        if let Some(parsed) = parse_copied_files(&String::from_utf8_lossy(&output.stdout)) {
            return Some(parsed);
        }
    }
    FALLBACK.lock().ok().and_then(|slot| slot.clone())
}

/// `"copy\nfile:///a\nfile:///b"` -> the operation and the paths.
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

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://").unwrap_or(uri);
    if !rest.starts_with('/') {
        return None;
    }
    // Percent-decoding, for the spaces and accents in real file names.
    let bytes = rest.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8(out).ok()?))
}

/// Paste into a folder: the clipboard says copy or move, we ask the fs worker
/// to perform it so file IO stays in the one place that does file IO.
fn paste(actions: &Sender<Action>, target: PathBuf) {
    let dir = container(&target);
    let Some((cut, paths)) = read_clipboard() else {
        let _ = actions.send(Action::Status("clipboard has no files".into()));
        return;
    };
    let mut pasted = 0;
    for from in paths {
        let Some(name) = from.file_name() else { continue };
        let to = dir.join(name);
        if to == from {
            continue;
        }
        let _ = actions.send(if cut {
            Action::MovePath { from, to }
        } else {
            Action::CopyPathTo { from, to }
        });
        pasted += 1;
    }
    if cut && pasted > 0 {
        // A cut is spent once it is pasted, exactly as in a file manager.
        if let Ok(mut slot) = FALLBACK.lock() {
            *slot = None;
        }
    }
    let _ = actions.send(Action::Status(format!("pasted {pasted} into {}", dir.display())));
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
