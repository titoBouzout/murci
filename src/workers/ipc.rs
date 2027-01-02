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

use crate::launch::{Launch, Named, What};
use crate::state::action::{Action, Waiter};
use crate::workers::desktops::DesktopsHandle;

pub struct IpcHandle {
    tx: Sender<Request>,
}

enum Request {
    /// Say what this path is and claim it. Answers with `Action::PathFound`.
    Open(PathBuf),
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
/// then the answer goes to `later` if it ever comes.
fn look(asked: PathBuf, patience: std::time::Duration, later: &Sender<Look>, actions: &Sender<Action>) -> Option<Look> {
    // No room in it: what is sent has been taken, or is still here to send on.
    let (tx, rx) = crossbeam_channel::bounded(0);
    let later = later.clone();
    let task = crate::state::progress::Work::new(format!("Opening {}", asked.file_name().unwrap_or(asked.as_os_str()).to_string_lossy())).start(actions);
    crate::workers::start("ipc", move || {
        let _task = task;
        let real = crate::disk::real(&asked).unwrap_or_else(|_| asked.clone());
        let folder = real.is_dir();
        if let Err(crossbeam_channel::SendError(look)) = tx.send(Look { asked, real, folder }) {
            let _ = later.send(look);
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

pub fn spawn(actions: Sender<Action>, desktops: DesktopsHandle) -> IpcHandle {
    let (tx, rx) = unbounded::<Request>();

    // With no runtime directory to meet in, every claim is granted, which is
    // exactly the behaviour of a single window — degraded, never wrong.
    let dir = registry_dir();
    let me = dir.as_ref().and_then(|dir| {
        let socket = socket_of(dir, std::process::id());
        let heard = listen(&socket, desktops);
        if heard.is_none() {
            complain!("a second launch will not be heard: nothing can listen at {}", socket.display());
        }
        Some((heard?, socket))
    });

    // Apart from what is asked for, which ends when nobody is left to ask.
    let (later, looks) = unbounded();
    crate::workers::start("ipc", move || {
        // Without a socket of our own nobody could ever reach us, so claiming
        // a file would strand it.
        let meeting = dir.as_deref().zip(me.as_ref().map(|(_, socket)| socket.as_path()));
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
        loop {
            let request = crossbeam_channel::select! {
                recv(rx) -> request => match request {
                    Ok(request) => Ok(request),
                    Err(_) => return,
                },
                recv(looks) -> look => Err(look.ok()),
            };
            let looked = match request {
                Ok(Request::Open(asked)) => {
                    let name = asked.display().to_string();
                    let looked = look(asked, if out == 0 { LOOK } else { LOOK_AGAIN }, &later, &actions);
                    if looked.is_none() {
                        out += 1;
                        let _ = actions.send(Action::Status(format!("waiting for the disk: {name}")));
                    }
                    looked
                }
                Err(look) => {
                    out -= 1;
                    look
                }
                Ok(Request::Claim(path)) => {
                    let elsewhere = elsewhere(&path, &mut published);
                    let _ = actions.send(Action::PathClaimed { path, elsewhere });
                    None
                }
                Ok(Request::Retract(path)) => {
                    if published.remove(&path)
                        && let Some((dir, me)) = meeting
                    {
                        retract(dir, me, &path);
                    }
                    None
                }
                Ok(Request::Shutdown(done)) => {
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

/// What became of giving a launch to the editor that is already running.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Peer {
    /// There is none.
    None,
    /// It took it, and this process has nothing left to do but exit.
    Took,
    /// It is there and does not answer: its session and its log are still its own.
    Silent,
}

/// Give this launch to the editor that is already running.
///
/// Called from `main`, before the window exists: a process that hands its
/// arguments over must never paint a frame, or starting the editor twice
/// flashes a window that immediately disappears.
///
/// What it costs when nothing is running: one directory listing of `run/` and
/// one refused connect per socket left behind by a process that crashed. Those
/// are swept while we are looking at them, so the cost is not paid twice.
pub fn handoff(launch: &Launch) -> Peer {
    let Some(dir) = registry_dir() else {
        return Peer::None;
    };
    let peer = match live_peer(&dir) {
        Ok(Some(peer)) => peer,
        Ok(None) => return Peer::None,
        Err(Unanswered) => return Peer::Silent,
    };

    #[cfg(windows)]
    let_forward(&peer);
    // Nothing at all is still a launch, the desktop icon clicked again, and
    // the answer to it is a window.
    let Ok(message) = serde_json::to_string(launch) else {
        return Peer::Silent;
    };
    if message.len() > HEARD {
        return Peer::Silent;
    }
    let given = meeting::connect(&peer).and_then(|mut stream| told(&mut stream, &format!("launch\t{message}\n")).map(|()| stream));
    let mut stream = match given {
        Ok(stream) => stream,
        Err(why) if is_gone(&peer, &why) => return Peer::None,
        Err(_) => return Peer::Silent,
    };
    if launch.wait && launch.files().next().is_some() {
        // However long it takes: it ends when they are closed, or the editor is.
        let _ = stream.set_read_timeout(None);
        let _ = std::io::copy(&mut stream, &mut std::io::sink());
    }
    Peer::Took
}

/// With no editor running, start one apart and wait for the files here: one
/// that is its own `--wait` ends when it is quit, and not when they are closed.
/// `false` when there is nothing to wait for or it did not start.
pub fn start_and_wait(launch: &Launch) -> bool {
    let Some(awaited) = launch.awaited() else {
        return false;
    };
    let Some(mut started) = start_apart() else {
        return false;
    };
    loop {
        // Before it is asked for: another launch may have been first, and then
        // this one ended by handing over to it.
        let is_over = !matches!(started.try_wait(), Ok(None));
        if handoff(&awaited) == Peer::Took {
            return true;
        }
        if is_over {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The editor on its own, away from the terminal this is: asked for the same,
/// but for waiting and for what only this one can read.
fn start_apart() -> Option<std::process::Child> {
    let mut command = crate::workers::program::quiet(crate::launch::program().ok()?);
    command
        .args(crate::launch::for_one_apart(std::env::args_os().skip(1)))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(crate::logfile::to_print_on().map_or_else(|_| std::process::Stdio::null(), std::process::Stdio::from));
    // A session of its own: neither Ctrl+C in the terminal nor closing it ends
    // the editor, and nothing it runs can ask for a password there.
    // SAFETY: the one call made between the two, which is allowed there.
    #[cfg(unix)]
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, || match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        })
    };
    command.spawn().map_err(|error| complain!("murci: {error}")).ok()
}

/// How long an editor started apart is given to open before it is believed to.
#[cfg(unix)]
const OPENING: std::time::Duration = std::time::Duration::from_secs(20);

/// With no editor running and a terminal to let go of, start one apart, and
/// give it what came through the pipe. `false` when there is no terminal, or no
/// window opened: then this one goes on, and says why where it can be read.
/// Windows never waits for a program with windows.
#[cfg(unix)]
pub fn start_and_leave(launch: &Launch) -> bool {
    // One whose messages somebody keeps is left where it is.
    if !std::io::IsTerminal::is_terminal(&std::io::stderr()) || launch.wait && launch.text.is_some() {
        return false;
    }
    let Some(dir) = registry_dir() else { return false };
    let Some(mut started) = start_apart() else { return false };
    let socket = socket_of(&dir, started.id());
    let began = std::time::Instant::now();
    while !socket.exists() {
        match started.try_wait() {
            Ok(None) if began.elapsed() < OPENING => std::thread::sleep(std::time::Duration::from_millis(20)),
            Ok(None) => break,
            // Handed over to one that was started at the same time.
            Ok(Some(status)) if status.success() => break,
            _ => return false,
        }
    }
    let piped = Launch { text: launch.text.clone(), token: launch.token.clone(), ..Default::default() };
    if piped.text.is_some() && handoff(&piped) != Peer::Took {
        complain!("murci: what came through the pipe did not reach the editor");
    }
    true
}

/// Where the editor of this process is reached.
fn socket_of(dir: &Path, pid: u32) -> PathBuf {
    dir.join(format!("w-{pid}.sock"))
}

/// And of which process an editor reached there is.
fn pid_of(socket: &Path) -> Option<u32> {
    socket.file_stem()?.to_str()?.strip_prefix("w-")?.parse().ok()
}

/// The longest line heard, which is a pipe's text and what goes with it.
const HEARD: usize = 256 * 1024 * 1024;

/// Windows lets only the program the user just started bring a window forward,
/// unless that one says which other may.
#[cfg(windows)]
fn let_forward(peer: &Path) {
    if let Some(pid) = pid_of(peer) {
        // SAFETY: a call with a number in it; a process that is gone is an error nothing depends on.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
    }
}

/// A path on one line, whatever is in its name: a newline or a byte that is
/// not text would otherwise end the message or arrive as another file.
pub fn written(path: &Path) -> String {
    const HELD: percent_encoding::AsciiSet = percent_encoding::CONTROLS.add(b'%');
    percent_encoding::percent_encode(path.as_os_str().as_encoded_bytes(), &HELD).to_string()
}

pub fn read_back(text: &str) -> PathBuf {
    let bytes: Vec<u8> = percent_encoding::percent_decode_str(text).collect();
    #[cfg(unix)]
    return PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes));
    #[cfg(not(unix))]
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

/// An editor is there and says nothing.
#[derive(Debug)]
struct Unanswered;

/// A process of this install that answers, given a while to: it may only be
/// waking up.
fn live_peer(dir: &Path) -> Result<Option<PathBuf>, Unanswered> {
    const TRIES: usize = 6;
    (1..TRIES).find_map(|_| answering(dir).ok()).map_or_else(|| answering(dir), Ok)
}

/// The first one found: there is normally one, and any of them can take a
/// launch. The socket of a process that is gone goes with it.
fn answering(dir: &Path) -> Result<Option<PathBuf>, Unanswered> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(None) };
    let mut is_silent = false;
    for entry in entries.flatten() {
        let socket = entry.path();
        if socket.extension().is_none_or(|e| e != "sock") {
            continue;
        }
        match ask(&socket, "ping\n") {
            Ok(()) => return Ok(Some(socket)),
            Err(why) if is_gone(&socket, &why) => _ = crate::workers::delete::file(&socket),
            Err(_) => is_silent = true,
        }
    }
    if is_silent { Err(Unanswered) } else { Ok(None) }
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
    let dir = match crate::launch::path_of_variable("MURCI_IPC_DIR").filter(|_| !cfg!(test)) {
        Some(dir) => dir,
        None => match crate::user::portable_root() {
            Some(root) => root.join("run"),
            None => {
                let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
                runtime_dir().join(format!("murci-{user}"))
            }
        },
    };
    let dir = reachable(dir, runtime_dir);
    std::fs::create_dir_all(dir.join("open")).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// The folder, or where one too deep for a socket's name to be bound meets:
/// a name every run from it comes to.
fn reachable(dir: PathBuf, near: impl FnOnce() -> PathBuf) -> PathBuf {
    /// The least any Unix leaves for the whole path, its terminator counted.
    const LONGEST: usize = 104;
    let longest = dir.join(format!("w-{}.sock", u32::MAX));
    match cfg!(unix) && longest.as_os_str().len() >= LONGEST {
        true => near().join(format!("murci-{:016x}", spread(&dir))),
        false => dir,
    }
}

/// The registry entry for a path: named by a hash of it, because a path is
/// longer than a file name may be, and holding the path itself so a collision
/// is something we can see rather than something we act on.
fn entry(dir: &Path, path: &Path) -> PathBuf {
    dir.join("open").join(format!("{:016x}", spread(path)))
}

/// FNV-1a. Not for security — only for spreading names — and written out
/// rather than taken from the standard hasher so the name a window writes
/// is the same name every other build of it looks for.
fn spread(path: &Path) -> u64 {
    path.as_os_str().as_encoded_bytes().iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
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
                match show(&owner, path) {
                    Ok(()) => return Claim::Elsewhere,
                    Err(why) if is_gone(&owner, &why) => {}
                    // It has the file all the same.
                    Err(_) => return Claim::Ours { published: false },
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

/// Tell the window listening on `socket` to show `path`. How a claim left
/// behind by a dead window is found.
fn show(socket: &Path, path: &Path) -> std::io::Result<()> {
    ask(socket, &format!("show\t{}\n", written(path)))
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
        if ask(&socket, "ping\n").is_err_and(|why| is_gone(&socket, &why)) {
            let _ = crate::workers::delete::file(&socket);
        }
    }
}

/// How long either side waits for the other to say its line.
const PATIENCE: std::time::Duration = std::time::Duration::from_millis(500);

fn ask(socket: &Path, message: &str) -> std::io::Result<()> {
    told(&mut meeting::connect(socket)?, message)
}

/// Whether nobody is there any more, rather than somebody too busy or stopped to
/// answer, or another user's: that one still has its files and its session.
/// Windows tells of a port nobody listens on as of one that is slow, so the
/// system is asked about the process.
fn is_gone(socket: &Path, why: &std::io::Error) -> bool {
    matches!(why.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) || !pid_of(socket).is_some_and(is_running)
}

#[cfg(unix)]
fn is_running(pid: u32) -> bool {
    let pid = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw);
    pid.is_some_and(|pid| matches!(rustix::process::test_kill_process(pid), Ok(()) | Err(rustix::io::Errno::PERM)))
}

#[cfg(windows)]
fn is_running(pid: u32) -> bool {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: a call with numbers in it; the handle it gives is ours to close.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return std::io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32);
    }
    // SAFETY: just opened, and nobody else's.
    let _closed = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut code = 0;
    // SAFETY: the handle is open until the end of this.
    unsafe { GetExitCodeProcess(process, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

/// Say a line and wait for the acknowledgement rather than assuming: a socket
/// file whose process is gone can still accept a write into the void on some
/// systems.
fn told(stream: &mut (impl Read + Write), message: &str) -> std::io::Result<()> {
    let mut reply = [0u8; 3];
    stream.write_all(message.as_bytes())?;
    stream.flush()?;
    stream.read_exact(&mut reply)?;
    match &reply {
        b"ok\n" => Ok(()),
        _ => Err(std::io::ErrorKind::InvalidData.into()),
    }
}

/// Listen for other windows. One line per connection, so a peer that dies
/// mid-sentence costs one accepted connection and nothing else.
fn listen(socket: &Path, desktops: DesktopsHandle) -> Option<meeting::Heard> {
    // Our own name, from our own pid: anything already there belonged to a
    // process that is not us.
    let _ = crate::workers::delete::file(socket);
    meeting::serve(socket, move |stream| hear(stream, &desktops))
}

#[cfg(unix)]
mod meeting {
    //! A socket that is a file in the folder both processes know.
    use super::PATIENCE;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    use rustix::event::{poll, PollFd, PollFlags};
    use rustix::io::Errno;

    pub fn connect(socket: &Path) -> std::io::Result<UnixStream> {
        let stream = UnixStream::connect(socket)?;
        stream.set_write_timeout(Some(PATIENCE))?;
        stream.set_read_timeout(Some(PATIENCE))?;
        Ok(stream)
    }

    /// Whoever calls is heard for as long as this is kept.
    pub struct Heard {
        _kept: UnixStream,
    }

    pub fn serve(socket: &Path, hear: impl Fn(UnixStream) + Send + 'static) -> Option<Heard> {
        let listener = UnixListener::bind(socket).ok()?;
        let (kept, let_go) = UnixStream::pair().ok()?;
        crate::workers::start("ipc", move || {
            loop {
                let mut either = [PollFd::new(&let_go, PollFlags::IN), PollFd::new(&listener, PollFlags::IN)];
                match poll(&mut either, None) {
                    Err(Errno::INTR) => continue,
                    Err(why) => return complain!("no longer heard by a second launch: {why}"),
                    Ok(_) if !either[0].revents().is_empty() => return,
                    Ok(_) => {}
                }
                if let Ok((stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(PATIENCE));
                    hear(stream);
                }
            }
        });
        Some(Heard { _kept: kept })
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const PASSWORD: usize = 32;

    pub fn connect(file: &Path) -> std::io::Result<TcpStream> {
        let said = std::fs::read_to_string(file)?;
        let at = said.trim_end().split_once('\n').and_then(|(port, password)| Some((port.parse().ok()?, password)));
        let (port, password) = at.ok_or(std::io::ErrorKind::InvalidData)?;
        let mut stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), PATIENCE)?;
        stream.set_write_timeout(Some(PATIENCE))?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.write_all(password.as_bytes())?;
        Ok(stream)
    }

    /// Whoever calls is heard for as long as this is kept.
    pub struct Heard {
        at: SocketAddr,
        over: Arc<AtomicBool>,
    }

    impl Drop for Heard {
        fn drop(&mut self) {
            self.over.store(true, Ordering::Relaxed);
            // One more caller, for it to look. Refused, it has gone already.
            let _ = TcpStream::connect_timeout(&self.at, PATIENCE);
        }
    }

    pub fn serve(file: &Path, hear: impl Fn(TcpStream) + Send + 'static) -> Option<Heard> {
        let mut random = [0u8; PASSWORD / 2];
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        let at = listener.local_addr().ok()?;
        getrandom::fill(&mut random).ok()?;
        let password: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        crate::disk::write(file, format!("{}\n{password}\n", at.port()).as_bytes()).ok()?;
        let over = Arc::new(AtomicBool::new(false));
        let is_over = over.clone();
        crate::workers::start("ipc", move || {
            for mut stream in listener.incoming().flatten() {
                if is_over.load(Ordering::Relaxed) {
                    return;
                }
                let _ = stream.set_read_timeout(Some(PATIENCE));
                let mut said = [0u8; PASSWORD];
                if stream.read_exact(&mut said).is_ok() && said == password.as_bytes() {
                    hear(stream);
                }
            }
        });
        Some(Heard { at, over })
    }
}

/// What another process was launched with, in the terms this one acts in.
fn hear(mut stream: impl Read + Write + Send + 'static, desktops: &DesktopsHandle) {
    let mut line = String::new();
    if BufReader::new((&mut stream).take(HEARD as u64 + 16)).read_line(&mut line).is_err() {
        return;
    }
    // Before it is read: whoever sent it waits a moment, and starts an editor of
    // its own with the same text if nothing is said by then.
    if stream.write_all(b"ok\n").is_err() {
        return;
    }
    let line = line.trim_end_matches('\n');
    let launch = match line.split_once('\t') {
        Some(("launch", said)) => serde_json::from_str(said).ok(),
        // What a claim sends when the file being asked for is one of ours.
        Some(("show", path)) => Some(Launch {
            named: vec![Named { path: read_back(path), what: What::File, place: None }],
            ..Default::default()
        }),
        _ => None,
    };
    if let Some(launch) = launch {
        let held = launch.wait.then(|| Waiter { _stream: Box::new(stream) });
        // Which window it goes to depends on the desktop they are on.
        desktops.then(Action::Launched { launch: Box::new(launch), held });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An install in a folder too deep for a socket still meets itself.
    #[cfg(unix)]
    #[test]
    fn a_folder_too_deep_for_a_socket_has_somewhere_to_meet() {
        let deep = temp_dir("deep").join("d".repeat(60)).join("e".repeat(60));
        std::fs::create_dir_all(&deep).unwrap();
        let (tx, _rx) = unbounded();
        assert!(listen(&deep.join("w-1.sock"), crate::workers::desktops::spawn(tx.clone())).is_none(), "this system binds a longer one");
        // By the name the system has for it, which on a Mac is shorter than its own.
        let near = reachable(deep, || std::env::temp_dir().join(crate::testing::temp_root().file_name().unwrap()));
        std::fs::create_dir_all(&near).unwrap();
        let socket = near.join("w-1.sock");
        let _heard = listen(&socket, crate::workers::desktops::spawn(tx)).unwrap();
        ask(&socket, "ping\n").unwrap();
    }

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
        let _heard = listen(&first, crate::workers::desktops::spawn(tx)).unwrap();

        assert!(matches!(
            claim(&dir, &first, &file),
            Claim::Ours { published: true }
        ));
        let second = dir.join("w-2.sock");
        assert!(matches!(claim(&dir, &second, &file), Claim::Elsewhere));

        // …and the first window was told to show it.
        let next = || rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Action::Launched { launch, .. } if launch.named[0].path == file));
    }

    /// A second launch is not a second editor: the process already running
    /// takes the folder as a window and the files as tabs, and the one that
    /// was started hands over and goes.
    #[test]
    fn a_second_launch_is_given_to_the_process_already_running() {
        let dir = temp_dir("handoff");
        let (tx, rx) = unbounded();
        let live = dir.join("w-10.sock");
        let _heard = listen(&live, crate::workers::desktops::spawn(tx)).unwrap();
        // One left behind by a process that crashed is passed over, and swept
        // when it is met: before the live one or not at all, as the directory reads.
        let ghost = dir.join("w-11.sock");
        std::fs::write(&ghost, b"").unwrap();

        let peer = live_peer(&dir).unwrap().expect("the process that answers");
        assert_eq!(peer, live);
        let dead = temp_dir("handoff-dead");
        let ghost = dead.join("w-12.sock");
        std::fs::write(&ghost, b"").unwrap();
        assert_eq!(live_peer(&dead).unwrap(), None);
        assert!(!ghost.exists(), "the socket of a dead process is swept");

        let next = || rx.recv_timeout(std::time::Duration::from_secs(2));
        let asked = Launch {
            named: vec![Named { path: "/tmp/project/a.rs".into(), what: What::File, place: Some((4, 2)) }],
            ..Default::default()
        };
        let line = |launch: &Launch| format!("launch\t{}\n", serde_json::to_string(launch).unwrap());
        ask(&peer, &line(&asked)).unwrap();
        let Ok(Action::Launched { launch, held: None }) = next() else { panic!("the launch did not arrive") };
        assert_eq!(*launch, asked);

        // One that waits is told when what it asked for is let go of.
        let mut stream = meeting::connect(&peer).unwrap();
        stream.set_read_timeout(Some(std::time::Duration::from_millis(50))).unwrap();
        told(&mut stream, &line(&Launch { wait: true, ..asked })).unwrap();
        let Ok(Action::Launched { held: Some(waiter), .. }) = next() else { panic!("nobody is waiting") };
        let mut byte = [0u8];
        assert!(stream.read(&mut byte).is_err(), "it went on too early");
        // Before: a Mac refuses it once nobody is on the other end.
        stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        drop(waiter);
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
    }

    /// The meeting Windows has, which any platform can hold: a launch is heard,
    /// one that does not know the password is not, and a dead one is found out.
    #[test]
    fn a_launch_is_heard_through_a_port_too() {
        let dir = temp_dir("port");
        let (tx, rx) = unbounded();
        let live = dir.join("w-20.sock");
        let desktops = crate::workers::desktops::spawn(tx);
        let heard = port::serve(&live, move |stream| hear(stream, &desktops)).unwrap();
        let say = |file: &Path, message: &str| port::connect(file).is_ok_and(|mut stream| told(&mut stream, message).is_ok());
        assert!(say(&live, "ping\n"));
        assert!(say(&live, &format!("show\t{}\n", written(Path::new("/tmp/a b\n%.rs")))));
        let next = || rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        assert!(matches!(next(), Action::Launched { launch, .. } if launch.named[0].path == *"/tmp/a b\n%.rs"));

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
        drop(heard);
        while say(&live, "ping\n") {
            std::thread::yield_now();
        }
    }

    /// An editor that is there and does not answer keeps its name and its files;
    /// one that is gone leaves both.
    #[test]
    fn an_editor_too_slow_to_answer_is_not_taken_for_a_dead_one() {
        let dir = temp_dir("slow");
        // This process is one that runs, and that number is no process's.
        let (slow, dead, me) = (socket_of(&dir, std::process::id()), socket_of(&dir, u32::MAX - 1), dir.join("w-41.sock"));
        #[cfg(unix)]
        let listeners = [&slow, &dead].map(|socket| std::os::unix::net::UnixListener::bind(socket).unwrap());
        #[cfg(windows)]
        let listeners = [&slow, &dead].map(|socket| {
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            std::fs::write(socket, format!("{}\npassword\n", listener.local_addr().unwrap().port())).unwrap();
            listener
        });
        let (held, left) = (PathBuf::from("/tmp/held.rs"), PathBuf::from("/tmp/left.rs"));
        assert!(matches!(claim(&dir, &slow, &held), Claim::Ours { published: true }));
        assert!(matches!(claim(&dir, &dead, &left), Claim::Ours { published: true }));
        assert!(matches!(claim(&dir, &me, &held), Claim::Ours { published: false }));
        assert!(matches!(claim(&dir, &me, &left), Claim::Ours { published: true }));
        assert!(answering(&dir).is_err());
        sweep(&dir, &me);
        assert!(slow.exists() && !dead.exists());
        assert_eq!(read_entry(&entry(&dir, &held)).unwrap().0, slow);
        drop(listeners);
    }

    /// A long text piped in is answered for once it is here, however long it
    /// then takes to read: an answer too late is the text opened twice.
    #[cfg(unix)]
    #[test]
    fn a_launch_is_answered_before_it_is_read() {
        let dir = temp_dir("long");
        let (tx, rx) = unbounded();
        let live = dir.join("w-30.sock");
        let _heard = listen(&live, crate::workers::desktops::spawn(tx)).unwrap();
        let text = "\u{1}".repeat(8 << 20);
        let message = format!("launch\t{}\n", serde_json::to_string(&Launch { text: Some(text.clone()), ..Default::default() }).unwrap());
        let mut stream = meeting::connect(&live).unwrap();
        told(&mut stream, &message).unwrap();
        let heard = std::time::Instant::now();
        let Action::Launched { launch, .. } = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap() else { panic!() };
        assert!(launch.text.as_ref() == Some(&text));
        assert!(heard.elapsed() > std::time::Duration::from_millis(20), "it was read before it was answered for");
    }

    /// A lookup nobody waited for is answered when it comes.
    #[test]
    fn a_disk_that_takes_its_time_is_not_waited_for() {
        let (tx, rx) = unbounded();
        let folder = crate::disk::real(crate::testing::temp_root()).unwrap();
        assert!(look(folder.clone(), std::time::Duration::from_secs(20), &tx, &crossbeam_channel::unbounded().0).is_some_and(|look| look.folder));
        for _ in 0..50 {
            if look(folder.clone(), std::time::Duration::ZERO, &tx, &crossbeam_channel::unbounded().0).is_none() {
                let Ok(look) = rx.recv_timeout(std::time::Duration::from_secs(20)) else {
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
        let _heard = listen(&live, crate::workers::desktops::spawn(tx)).unwrap();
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
