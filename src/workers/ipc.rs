//! One file, one buffer — across processes too.
//!
//! Windows are viewports of this process and share everything, so this is not
//! about them: it is about the *second launch*. A person can always start the
//! editor again — from a terminal, from a file manager, from the desktop
//! entry — and that second process cannot share a rope with the first.
//!
//! So it does not try to be a second editor. [`handoff`] runs before there is
//! a window at all: if this install is already running, the launch is sent to
//! it — the folder as a window, the files as tabs — and this process exits
//! without ever painting a frame. One process is what makes one file one
//! buffer, one undo history, one set of places remembered on the way out.
//!
//! It can still fail to find the first process — no runtime directory, two
//! launches racing each other from cold —
//! and then two processes do exist. That is the case the *claim* covers, and
//! it is the older half of this module: before a file is read from disk the
//! process claims it in a registry, and a claim that is already someone
//! else's is not a second buffer but a message to the process that owns the
//! file, which brings that file forward and raises itself. There is never a
//! second view of a file with its own idea of what the file says, so there is
//! never a save that throws the other one away.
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
    /// Say what this path is and claim it. Answers with `Action::PathFound`.
    Open(PathBuf),
    /// [`Request::Open`], once a disk that took its time has answered.
    Looked(Look),
    /// Ask for the right to a path known to be the file's own. Answers with
    /// `Action::PathClaimed`.
    Claim(PathBuf),
    /// Give it up: the last view of this file closed.
    Retract(PathBuf),
    /// Give up everything and take the socket down. Answers when done.
    Shutdown(Sender<()>),
}

/// What the disk says about a path somebody asked for.
struct Look {
    asked: PathBuf,
    /// The one name the file or folder has, whatever it was asked for by.
    real: PathBuf,
    folder: bool,
}

/// How long the opens behind one wait for its disk to answer, and how long
/// while another is still out: a mount that is gone holds up the rest once.
const LOOK: std::time::Duration = std::time::Duration::from_secs(2);
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(100);

/// Ask the disk about a path, on a thread that can be left behind: nothing can
/// call off a lookup on a disk that does not answer. `None` when it was, and
/// then the answer comes as a [`Request::Looked`] if it ever does.
fn look(asked: PathBuf, patience: std::time::Duration, later: &Sender<Request>, actions: &Sender<Action>) -> Option<Look> {
    // No room in it: what is sent has been taken, or is still here to send on.
    let (tx, rx) = crossbeam_channel::bounded(0);
    let later = later.clone();
    let task = crate::state::progress::Work::new(format!("Opening {}", asked.file_name().unwrap_or(asked.as_os_str()).to_string_lossy())).passing().start(actions);
    std::thread::spawn(move || {
        let _task = task;
        let real = dunce::canonicalize(&asked).unwrap_or_else(|_| asked.clone());
        let folder = real.is_dir();
        if let Err(crossbeam_channel::SendError(look)) = tx.send(Look { asked, real, folder }) {
            let _ = later.send(Request::Looked(look));
        }
    });
    rx.recv_timeout(patience).ok()
}

impl IpcHandle {
    pub fn open(&self, path: PathBuf) {
        let _ = self.tx.send(Request::Open(path));
    }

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

    // With no runtime directory to meet in, every claim is granted, which is
    // exactly the behaviour of a single window — degraded, never wrong.
    let dir = registry_dir();
    let me = dir.as_ref().and_then(|dir| {
        let socket = dir.join(format!("w-{}.sock", std::process::id()));
        listen(&socket, actions.clone()).then_some(socket)
    });

    let later = tx.clone();
    std::thread::spawn(move || {
        // Without a socket of our own nobody could ever reach us, so claiming
        // a file would strand it.
        let meeting = dir.as_deref().zip(me.as_deref());
        // A window that was killed rather than closed leaves its socket behind.
        // Claims naming it are cleared when someone wants that file, but the
        // socket itself has nobody to notice it: sweep once, off the UI thread,
        // so the directory does not grow for the life of the login session.
        if let Some((dir, me)) = meeting {
            sweep(dir, me);
        }
        let mut published: HashSet<PathBuf> = HashSet::new();
        // Whether another process has it, and has been told to show it.
        let elsewhere = |path: &Path, published: &mut HashSet<PathBuf>| {
            let Some((dir, me)) = meeting else { return false };
            match claim(dir, me, path) {
                Claim::Ours { published: yes } => {
                    if yes {
                        published.insert(path.to_path_buf());
                    }
                    false
                }
                Claim::Elsewhere => true,
            }
        };
        // Lookups left behind, whose disks have not answered.
        let mut out = 0usize;
        while let Ok(request) = rx.recv() {
            let looked = match request {
                Request::Open(asked) => {
                    let name = asked.display().to_string();
                    let looked = look(asked, if out == 0 { LOOK } else { LOOK_AGAIN }, &later, &actions);
                    if looked.is_none() {
                        out += 1;
                        let _ = actions.send(Action::Status(format!("waiting for the disk: {name}")));
                    }
                    looked
                }
                Request::Looked(look) => {
                    out -= 1;
                    Some(look)
                }
                Request::Claim(path) => {
                    let elsewhere = elsewhere(&path, &mut published);
                    let _ = actions.send(Action::PathClaimed { path, elsewhere });
                    None
                }
                Request::Retract(path) => {
                    if published.remove(&path)
                        && let Some((dir, me)) = meeting
                    {
                        retract(dir, me, &path);
                    }
                    None
                }
                Request::Shutdown(done) => {
                    if let Some((dir, me)) = meeting {
                        for path in &published {
                            retract(dir, me, path);
                        }
                        let _ = crate::workers::delete::file(me);
                    }
                    let _ = done.send(());
                    return;
                }
            };
            if let Some(Look { asked, real, folder }) = looked {
                let elsewhere = !folder && elsewhere(&real, &mut published);
                let _ = actions.send(Action::PathFound { asked, path: real, folder, elsewhere });
            }
        }
    });

    IpcHandle { tx }
}

// ---------------------------------------------------------------------------
// The second launch
// ---------------------------------------------------------------------------

/// Give this launch to the editor that is already running. `true` means it
/// took it, and this process has nothing left to do but exit.
///
/// Called from `main`, before the window exists: a process that hands its
/// arguments over must never paint a frame, or starting the editor twice
/// flashes a window that immediately disappears.
///
/// The arguments must be absolute by the time they get here — the process on
/// the other end has a working directory of its own, and `./notes.md` means
/// something different there.
///
/// What it costs when nothing is running: one directory listing of `run/` and
/// one refused connect per socket left behind by a process that crashed. Those
/// are swept while we are looking at them, so the cost is not paid twice.
pub fn handoff(args: &[PathBuf]) -> bool {
    let Some(dir) = registry_dir() else {
        return false;
    };
    let Some(peer) = live_peer(&dir) else {
        return false;
    };

    // A folder is a project and gets a window; the files then land in it,
    // because the window that was just made is the one the process is in.
    // Nothing at all is still a launch — the desktop icon, clicked again —
    // and the answer to it is a window.
    let mut messages: Vec<String> = args
        .iter()
        .filter(|path| path.is_dir())
        .map(|path| format!("folder\t{}\n", written(path)))
        .collect();
    if messages.is_empty() && args.iter().all(|path| path.is_dir()) {
        messages.push("new\n".into());
    }
    messages.extend(
        args.iter()
            .filter(|path| !path.is_dir())
            // One that is not there yet is a file to make.
            .map(|path| format!("{}\t{}\n", if path.exists() { "show" } else { "make" }, written(path))),
    );

    // One connection per message, and the first one is the commitment: once
    // the other process has been told to do something, doing it here as well
    // would open the same thing twice. A peer that dies mid-launch costs the
    // rest of the arguments, which is the same as having been killed a
    // moment later.
    let mut handed = false;
    for message in messages {
        if say(&peer, &message) {
            handed = true;
        } else if !handed {
            return false;
        }
    }
    handed
}

/// A path on one line, whatever is in its name: a newline or a byte that is
/// not text would otherwise end the message or arrive as another file.
fn written(path: &Path) -> String {
    const HELD: percent_encoding::AsciiSet = percent_encoding::CONTROLS.add(b'%');
    percent_encoding::percent_encode(path.as_os_str().as_encoded_bytes(), &HELD).to_string()
}

fn read_back(text: &str) -> PathBuf {
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(text).collect();
    #[cfg(unix)]
    return PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes));
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

/// A process of this install that answers. The first one found — there is
/// normally one, and any of them can take a launch. Sockets that do not answer
/// belong to a process that is gone, and go with it.
fn live_peer(dir: &Path) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let socket = entry.path();
        if socket.extension().is_none_or(|e| e != "sock") {
            continue;
        }
        if say(&socket, "ping\n") {
            return Some(socket);
        }
        let _ = crate::workers::delete::file(&socket);
    }
    None
}

// ---------------------------------------------------------------------------
// The meeting place
// ---------------------------------------------------------------------------

/// `$MURCI_IPC_DIR`, else `run/` beside the binary, else a per-user
/// directory under the runtime dir for an install that cannot be written to.
/// Created 0700: what is in here is a list of the files someone is editing.
///
/// Beside the binary rather than in `/run` because the two processes that have
/// to find each other are two runs of *this install* — which is the thing that
/// can be copied to another disk and started from there — and because an
/// editor that claims to keep everything in one folder cannot quietly keep
/// this one somewhere else.
fn registry_dir() -> Option<PathBuf> {
    let dir = match std::env::var_os("MURCI_IPC_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => match crate::user::portable_root() {
            Some(root) => root.join("run"),
            None => {
                let base = std::env::var_os("XDG_RUNTIME_DIR")
                    .map(PathBuf::from)
                    .unwrap_or_else(std::env::temp_dir);
                let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
                base.join(format!("murci-{user}"))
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
                let record = format!("{}\n{}\n", written(me), written(path));
                let published = file.write_all(record.as_bytes()).is_ok();
                if !published {
                    let _ = crate::workers::delete::file(&entry);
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
                if crate::workers::delete::file(&entry).is_err() {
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
    if let Some((owner, claimed)) = read_entry(&entry)
        && owner == me && claimed == path {
            let _ = crate::workers::delete::file(&entry);
        }
}

fn read_entry(entry: &Path) -> Option<(PathBuf, PathBuf)> {
    let text = std::fs::read_to_string(entry).ok()?;
    let mut lines = text.lines();
    let owner = read_back(lines.next()?);
    let path = read_back(lines.next()?);
    Some((owner, path))
}

// ---------------------------------------------------------------------------
// Talking to the window that has it
// ---------------------------------------------------------------------------

/// Tell the window listening on `socket` to show `path`. False means it did
/// not answer, which is how a claim left behind by a dead window is found.
fn show(socket: &Path, path: &Path) -> bool {
    say(socket, &format!("show\t{}\n", written(path)))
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
            let _ = crate::workers::delete::file(&socket);
        }
    }
}

/// How long either side waits for the other to say its line.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(500);

fn say(socket: &Path, message: &str) -> bool {
    meeting::connect(socket).is_some_and(|stream| told(stream, message))
}

/// Say a line and wait for the acknowledgement rather than assuming: a socket
/// file whose process is gone can still accept a write into the void on some
/// systems.
fn told(mut stream: impl Read + Write, message: &str) -> bool {
    let mut reply = [0u8; 3];
    stream.write_all(message.as_bytes()).is_ok()
        && stream.flush().is_ok()
        && stream.read_exact(&mut reply).is_ok()
        && &reply == b"ok\n"
}

/// Listen for other windows. One line per connection, so a peer that dies
/// mid-sentence costs one accepted connection and nothing else.
fn listen(socket: &Path, actions: Sender<Action>) -> bool {
    // Our own name, from our own pid: anything already there belonged to a
    // process that is not us.
    let _ = crate::workers::delete::file(socket);
    meeting::serve(socket, move |stream| hear(stream, &actions))
}

#[cfg(unix)]
mod meeting {
    //! A socket that is a file in the folder both processes know.
    use super::PATIENCE;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    pub fn connect(socket: &Path) -> Option<UnixStream> {
        let stream = UnixStream::connect(socket).ok()?;
        let _ = stream.set_write_timeout(Some(PATIENCE));
        let _ = stream.set_read_timeout(Some(PATIENCE));
        Some(stream)
    }

    pub fn serve(socket: &Path, hear: impl Fn(UnixStream) + Send + 'static) -> bool {
        let Ok(listener) = UnixListener::bind(socket) else { return false };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(PATIENCE));
                hear(stream);
            }
        });
        true
    }
}

#[cfg(not(unix))]
use port as meeting;

/// The same meeting where a socket cannot be a file, as on Windows: a port only
/// this machine reaches, with its number and a password in the file, so that
/// only somebody who can read the folder is heard.
#[cfg(any(not(unix), test))]
mod port {
    use super::PATIENCE;
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
    use std::path::Path;

    const PASSWORD: usize = 32;

    pub fn connect(file: &Path) -> Option<TcpStream> {
        let said = std::fs::read_to_string(file).ok()?;
        let (port, password) = said.trim_end().split_once('\n')?;
        let there = SocketAddr::from((Ipv4Addr::LOCALHOST, port.parse().ok()?));
        let mut stream = TcpStream::connect_timeout(&there, PATIENCE).ok()?;
        let _ = stream.set_write_timeout(Some(PATIENCE));
        let _ = stream.set_read_timeout(Some(PATIENCE));
        stream.write_all(password.as_bytes()).ok()?;
        Some(stream)
    }

    pub fn serve(file: &Path, hear: impl Fn(TcpStream) + Send + 'static) -> bool {
        let mut random = [0u8; PASSWORD / 2];
        let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) else { return false };
        let (Ok(at), Ok(())) = (listener.local_addr(), getrandom::fill(&mut random)) else { return false };
        let password: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        if crate::disk::write(file, format!("{}\n{password}\n", at.port()).as_bytes()).is_err() {
            return false;
        }
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(PATIENCE));
                let mut said = [0u8; PASSWORD];
                if stream.read_exact(&mut said).is_ok() && said == password.as_bytes() {
                    hear(stream);
                }
            }
        });
        true
    }
}

/// What another process was launched with, in the terms this one acts in.
fn hear(mut stream: impl Read + Write, actions: &Sender<Action>) {
    let mut line = String::new();
    if BufReader::new(&mut stream).read_line(&mut line).is_err() {
        return;
    }
    let _ = stream.write_all(b"ok\n");
    // `show` is also what a claim sends when the file being asked for is one
    // of ours.
    let line = line.trim_end_matches('\n');
    if let Some(path) = line.strip_prefix("make\t") {
        let _ = actions.send(crate::app::open_named(read_back(path)));
    } else if let Some(path) = line.strip_prefix("show\t") {
        let _ = actions.send(Action::OpenPath(read_back(path)));
    } else if let Some(path) = line.strip_prefix("folder\t") {
        // A folder is a place to work, so it gets a window of its own: the
        // window someone is working in keeps its tree and its tabs.
        // `OpenFolder` rather than `AddTreeRoot` because a new window comes up
        // showing what the one it came from shows — the wrong answer for a
        // folder somebody just asked for by name, which would arrive with
        // somebody else's projects beside it.
        let _ = actions.send(Action::NewWindow);
        let _ = actions.send(Action::OpenFolder(read_back(path)));
    } else if line == "new" {
        let _ = actions.send(Action::NewWindow);
    } else {
        return;
    }
    let _ = actions.send(Action::RaiseWindow);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        // Short: a Mac's socket path holds about a hundred bytes, and its temp folder takes most.
        let dir = crate::testing::temp_root().join(format!("ipc-{name}"));
        let _ = crate::workers::delete::dir_all(&dir);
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
        let next = || rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Action::OpenPath(p) if p == file));
        assert!(matches!(next(), Action::RaiseWindow));
    }

    /// A second launch is not a second editor: the process already running
    /// takes the folder as a window and the files as tabs, and the one that
    /// was started hands over and goes.
    #[test]
    fn a_second_launch_is_given_to_the_process_already_running() {
        let dir = temp_dir("handoff");
        let (tx, rx) = unbounded();
        let live = dir.join("w-10.sock");
        assert!(listen(&live, tx));
        // One left behind by a process that crashed is passed over, and swept
        // when it is met: before the live one or not at all, as the directory reads.
        let ghost = dir.join("w-11.sock");
        std::fs::write(&ghost, b"").unwrap();

        let peer = live_peer(&dir).expect("the process that answers");
        assert_eq!(peer, live);
        let dead = temp_dir("handoff-dead");
        let ghost = dead.join("w-12.sock");
        std::fs::write(&ghost, b"").unwrap();
        assert_eq!(live_peer(&dead), None);
        assert!(!ghost.exists(), "the socket of a dead process is swept");

        // A folder: a window of its own, showing it.
        assert!(say(&peer, "folder\t/tmp/project\n"));
        let next = || rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Action::NewWindow));
        assert!(matches!(next(), Action::OpenFolder(p) if p == *"/tmp/project"));
        assert!(matches!(next(), Action::RaiseWindow));

        // A file: a tab where the user already is.
        assert!(say(&peer, "show\t/tmp/project/a.rs\n"));
        assert!(matches!(next(), Action::OpenPath(p) if p == *"/tmp/project/a.rs"));
        assert!(matches!(next(), Action::RaiseWindow));

        // Nothing at all — the desktop icon, clicked again — is a window.
        assert!(say(&peer, "new\n"));
        assert!(matches!(next(), Action::NewWindow));
        assert!(matches!(next(), Action::RaiseWindow));
    }

    /// The meeting Windows has, which any platform can hold: a launch is heard,
    /// one that does not know the password is not, and a dead one is found out.
    #[test]
    fn a_launch_is_heard_through_a_port_too() {
        let dir = temp_dir("port");
        let (tx, rx) = unbounded();
        let live = dir.join("w-20.sock");
        assert!(port::serve(&live, move |stream| hear(stream, &tx)));
        let say = |file: &Path, message: &str| port::connect(file).is_some_and(|stream| told(stream, message));
        assert!(say(&live, "ping\n"));
        assert!(say(&live, &format!("show\t{}\n", written(Path::new("/tmp/a b\n%.rs")))));
        let next = || rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Action::OpenPath(p) if p == *"/tmp/a b\n%.rs"));
        assert!(matches!(next(), Action::RaiseWindow));

        let there = std::fs::read_to_string(&live).unwrap();
        let (number, password) = there.trim_end().split_once('\n').unwrap();
        let wrong = dir.join("w-21.sock");
        std::fs::write(&wrong, format!("{number}\n{}\n", "0".repeat(password.len()))).unwrap();
        assert!(!say(&wrong, "new\n"));
        for dead in ["", "1\n", "x\ny\n"] {
            std::fs::write(&wrong, dead).unwrap();
            assert!(!say(&wrong, "new\n"));
        }
        assert!(rx.try_recv().is_err());
        assert!(say(&live, "ping\n"), "and it goes on listening");
    }

    /// A lookup nobody waited for is answered when it comes.
    #[test]
    fn a_disk_that_takes_its_time_is_not_waited_for() {
        let (tx, rx) = unbounded();
        let folder = dunce::canonicalize(crate::testing::temp_root()).unwrap();
        assert!(look(folder.clone(), std::time::Duration::from_secs(20), &tx, &crossbeam_channel::unbounded().0).is_some_and(|look| look.folder));
        for _ in 0..50 {
            if look(folder.clone(), std::time::Duration::ZERO, &tx, &crossbeam_channel::unbounded().0).is_none() {
                let Ok(Request::Looked(look)) = rx.recv_timeout(std::time::Duration::from_secs(20)) else {
                    panic!("the answer was lost");
                };
                assert_eq!(look.real, folder);
            }
            assert!(rx.try_recv().is_err());
        }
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
