//! One file, one buffer — across windows too.
//!
//! A window is a process here (`open in new window` spawns one), so two
//! windows cannot literally share a rope. What they share instead is the
//! *right to hold* a path: before a file is read from disk, the window claims
//! it in a registry under the runtime directory. A claim that is already
//! someone else's is not a second buffer — it is a message to the window that
//! owns the file, which brings that file forward and raises itself. There is
//! never a second view of a file with its own idea of what the file says, so
//! there is never a save that throws the other one away.
//!
//! The registry is one small file per open path, named by a hash of it and
//! holding the owner's socket and the path itself. Created with `create_new`,
//! so two windows opening the same file at the same moment resolve to one
//! winner without a lock. A file left behind by a window that crashed is
//! detected by its socket refusing to connect, and taken over.
//!
//! Everything here happens on this worker's thread: the claim, the connect,
//! the registry writes. The UI thread only sends a request and takes an
//! `Action` back, like every other worker.

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use crossbeam_channel::{Sender, unbounded};

use crate::state::action::Action;

pub struct IpcHandle {
    tx: Sender<Request>,
}

enum Request {
    /// Ask for the right to open this path. Answers with `Action::PathClaimed`.
    Claim(PathBuf),
    /// Give it up: the last view of this file closed.
    Retract(PathBuf),
    /// Give up everything and take the socket down. Answers when done.
    Shutdown(Sender<()>),
}

impl IpcHandle {
    pub fn claim(&self, path: PathBuf) {
        let _ = self.tx.send(Request::Claim(path));
    }

    pub fn retract(&self, path: PathBuf) {
        let _ = self.tx.send(Request::Retract(path));
    }

    /// Called from `on_exit`, where blocking briefly is free: the registry has
    /// to be clean before the process goes, or the next window that wants one
    /// of these files pays a failed connect to discover we are gone.
    pub fn shutdown(&self) {
        let (done, wait) = unbounded();
        if self.tx.send(Request::Shutdown(done)).is_ok() {
            let _ = wait.recv_timeout(std::time::Duration::from_millis(500));
        }
    }
}

/// What a claim came back as.
enum Claim {
    /// Ours to open. `published` is false when the registry could not be
    /// written at all — we still open the file, we just cannot promise
    /// anything to anyone else.
    Ours { published: bool },
    /// Another window has it, and has been told to show it.
    Elsewhere,
}

pub fn spawn(actions: Sender<Action>) -> IpcHandle {
    let (tx, rx) = unbounded::<Request>();

    let Some(dir) = registry_dir() else {
        // No runtime directory to meet in. Every claim is granted, which is
        // exactly the behaviour of a single window — degraded, never wrong.
        std::thread::spawn(move || {
            while let Ok(request) = rx.recv() {
                match request {
                    Request::Claim(path) => {
                        let _ = actions.send(Action::PathClaimed { path, elsewhere: false });
                    }
                    Request::Retract(_) => {}
                    Request::Shutdown(done) => {
                        let _ = done.send(());
                        return;
                    }
                }
            }
        });
        return IpcHandle { tx };
    };

    let socket = dir.join(format!("w-{}.sock", std::process::id()));
    let listening = listen(&socket, actions.clone());

    std::thread::spawn(move || {
        let me = listening.then(|| socket.clone());
        // A window that was killed rather than closed leaves its socket behind.
        // Claims naming it are cleared when someone wants that file, but the
        // socket itself has nobody to notice it: sweep once, off the UI thread,
        // so the directory does not grow for the life of the login session.
        if let Some(me) = me.as_deref() {
            sweep(&dir, me);
        }
        let mut published: HashSet<PathBuf> = HashSet::new();
        while let Ok(request) = rx.recv() {
            match request {
                Request::Claim(path) => {
                    let elsewhere = match me.as_deref() {
                        // Without a socket of our own nobody could ever reach
                        // us, so claiming a file would strand it.
                        None => false,
                        Some(me) => match claim(&dir, me, &path) {
                            Claim::Ours { published: yes } => {
                                if yes {
                                    published.insert(path.clone());
                                }
                                false
                            }
                            Claim::Elsewhere => true,
                        },
                    };
                    let _ = actions.send(Action::PathClaimed { path, elsewhere });
                }
                Request::Retract(path) => {
                    if published.remove(&path) {
                        if let Some(me) = me.as_deref() {
                            retract(&dir, me, &path);
                        }
                    }
                }
                Request::Shutdown(done) => {
                    if let Some(me) = me.as_deref() {
                        for path in &published {
                            retract(&dir, me, path);
                        }
                        let _ = std::fs::remove_file(me);
                    }
                    let _ = done.send(());
                    return;
                }
            }
        }
    });

    IpcHandle { tx }
}

// ---------------------------------------------------------------------------
// The meeting place
// ---------------------------------------------------------------------------

/// `$TEXTEDITOR_IPC_DIR`, else `run/` beside the binary, else a per-user
/// directory under the runtime dir for an install that cannot be written to.
/// Created 0700: what is in here is a list of the files someone is editing.
///
/// Beside the binary rather than in `/run` because the two processes that have
/// to find each other are two runs of *this install* — which is the thing that
/// can be copied to another disk and started from there — and because an
/// editor that claims to keep everything in one folder cannot quietly keep
/// this one somewhere else.
fn registry_dir() -> Option<PathBuf> {
    if !cfg!(unix) {
        return None;
    }
    let dir = match std::env::var_os("TEXTEDITOR_IPC_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => match crate::user::portable_root() {
            Some(root) => root.join("run"),
            None => {
                let base = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
                base.join(format!("text-editor-{user}"))
            }
        },
    };
    std::fs::create_dir_all(dir.join("open")).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

/// The registry entry for a path: named by a hash of it, because a path is
/// longer than a file name may be, and holding the path itself so a collision
/// is something we can see rather than something we act on.
fn entry(dir: &Path, path: &Path) -> PathBuf {
    let bytes = path.as_os_str().as_encoded_bytes();
    // FNV-1a. Not for security — only for spreading names — and written out
    // rather than taken from the standard hasher so the name a window writes
    // is the same name every other build of it looks for.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    dir.join("open").join(format!("{hash:016x}"))
}

fn claim(dir: &Path, me: &Path, path: &Path) -> Claim {
    let entry = entry(dir, path);
    // Bounded: each turn either answers or removes one dead claim.
    for _ in 0..3 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&entry)
        {
            Ok(mut file) => {
                let record = format!("{}\n{}\n", me.display(), path.display());
                let published = file.write_all(record.as_bytes()).is_ok();
                if !published {
                    let _ = std::fs::remove_file(&entry);
                }
                return Claim::Ours { published };
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let Some((owner, claimed)) = read_entry(&entry) else {
                    // Written but not yet filled in, or unreadable. Leave it
                    // to whoever is writing it and open our own view rather
                    // than deleting a claim we cannot read.
                    return Claim::Ours { published: false };
                };
                if claimed != path {
                    // Two paths, one hash. Astronomically unlikely, and the
                    // honest answer is to open the file without a claim.
                    return Claim::Ours { published: false };
                }
                if owner == me {
                    // Ours already — a message from another window arriving
                    // for a file we claimed a moment ago lands here.
                    return Claim::Ours { published: true };
                }
                if show(&owner, path) {
                    return Claim::Elsewhere;
                }
                // Nobody home: the window that claimed this is gone.
                if std::fs::remove_file(&entry).is_err() {
                    return Claim::Ours { published: false };
                }
            }
            Err(_) => return Claim::Ours { published: false },
        }
    }
    Claim::Ours { published: false }
}

fn retract(dir: &Path, me: &Path, path: &Path) {
    let entry = entry(dir, path);
    // Only ever our own claim: a stale name reused by another window is that
    // window's now.
    if let Some((owner, claimed)) = read_entry(&entry) {
        if owner == me && claimed == path {
            let _ = std::fs::remove_file(&entry);
        }
    }
}

fn read_entry(entry: &Path) -> Option<(PathBuf, PathBuf)> {
    let text = std::fs::read_to_string(entry).ok()?;
    let mut lines = text.lines();
    let owner = PathBuf::from(lines.next()?);
    let path = PathBuf::from(lines.next()?);
    Some((owner, path))
}

// ---------------------------------------------------------------------------
// Talking to the window that has it
// ---------------------------------------------------------------------------

/// Tell the window listening on `socket` to show `path`. False means it did
/// not answer, which is how a claim left behind by a dead window is found.
fn show(socket: &Path, path: &Path) -> bool {
    say(socket, &format!("show\t{}\n", path.display()))
}

/// Every socket that answers nothing is a window that is gone.
fn sweep(dir: &Path, me: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let socket = entry.path();
        if socket == me || socket.extension().is_none_or(|e| e != "sock") {
            continue;
        }
        if !say(&socket, "ping\n") {
            let _ = std::fs::remove_file(&socket);
        }
    }
}

#[cfg(unix)]
fn say(socket: &Path, message: &str) -> bool {
    use std::os::unix::net::UnixStream;
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    let timeout = std::time::Duration::from_millis(500);
    let _ = stream.set_write_timeout(Some(timeout));
    let _ = stream.set_read_timeout(Some(timeout));
    if stream.write_all(message.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();
    // Wait for the acknowledgement rather than assuming: a socket file whose
    // process is gone can still accept a write into the void on some systems.
    let mut reply = [0u8; 3];
    stream.read_exact(&mut reply).is_ok() && &reply == b"ok\n"
}

#[cfg(not(unix))]
fn say(_socket: &Path, _message: &str) -> bool {
    false
}

/// Listen for other windows. One line per connection, so a peer that dies
/// mid-sentence costs one accepted connection and nothing else.
#[cfg(unix)]
fn listen(socket: &Path, actions: Sender<Action>) -> bool {
    use std::os::unix::net::UnixListener;
    // Our own name, from our own pid: anything already there belonged to a
    // process that is not us.
    let _ = std::fs::remove_file(socket);
    let Ok(listener) = UnixListener::bind(socket) else {
        return false;
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(500)));
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let _ = stream.write_all(b"ok\n");
            if let Some(path) = line.trim_end_matches('\n').strip_prefix("show\t") {
                let _ = actions.send(Action::OpenPath(PathBuf::from(path)));
                let _ = actions.send(Action::RaiseWindow);
            }
        }
    });
    true
}

#[cfg(not(unix))]
fn listen(_socket: &Path, _actions: Sender<Action>) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("text-editor-ipc-test-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("open")).unwrap();
        dir
    }

    /// The whole point: the second window to ask for a file does not get it.
    #[test]
    fn a_second_window_is_sent_to_the_first() {
        let dir = temp_dir("second");
        let file = PathBuf::from("/tmp/some/file.rs");
        let (tx, rx) = unbounded();
        let first = dir.join("w-1.sock");
        assert!(listen(&first, tx));

        assert!(matches!(
            claim(&dir, &first, &file),
            Claim::Ours { published: true }
        ));
        let second = dir.join("w-2.sock");
        assert!(matches!(claim(&dir, &second, &file), Claim::Elsewhere));

        // …and the first window was told to show it.
        let action = rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(matches!(action, Action::OpenPath(p) if p == file));
        assert!(matches!(rx.try_recv(), Ok(Action::RaiseWindow)));
    }

    /// A window that crashed leaves a claim behind. The next one takes it over
    /// rather than refusing to open the file forever.
    #[test]
    fn a_dead_window_loses_its_claim() {
        let dir = temp_dir("dead");
        let file = PathBuf::from("/tmp/some/other.rs");
        let ghost = dir.join("w-nobody.sock");
        assert!(matches!(
            claim(&dir, &ghost, &file),
            Claim::Ours { published: true }
        ));

        let live = dir.join("w-3.sock");
        let (tx, _rx) = unbounded();
        assert!(listen(&live, tx));
        assert!(matches!(
            claim(&dir, &live, &file),
            Claim::Ours { published: true }
        ));
        // The claim is the live window's now, and retracting from the ghost
        // must not touch it.
        retract(&dir, &ghost, &file);
        assert!(read_entry(&entry(&dir, &file)).is_some());
        retract(&dir, &live, &file);
        assert!(read_entry(&entry(&dir, &file)).is_none());

        // And the socket it left behind is swept, while the live one stays.
        std::fs::write(&ghost, b"").unwrap();
        sweep(&dir, &live);
        assert!(!ghost.exists());
        assert!(live.exists());
    }
}
