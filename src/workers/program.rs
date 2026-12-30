//! Finding a program and running it with its output handed over as it comes.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
pub mod windows;
#[cfg(unix)]
mod login;

/// Where programs are looked for, and what one that is started is told: the
/// environment's `PATH`, behind the login shell's when the desktop started the
/// editor and no shell had a say. May wait for that shell, once: not on the UI
/// thread.
pub fn search_path() -> std::ffi::OsString {
    let own = std::env::var_os("PATH").unwrap_or_default();
    #[cfg(unix)]
    if let Some(shells) = login::path() {
        return login::joined(shells, &own);
    }
    own
}

/// A program run for what it says and never for a window of its own, which is
/// all of them but those the user asked to see (`workers::os`).
pub fn quiet(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut command = bare(program);
    #[cfg(unix)]
    if login::path().is_some() {
        command.env("PATH", search_path());
    }
    command
}

/// [`quiet`], with the environment as it came.
fn bare(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(unused_mut))]
    let mut command = Command::new(program);
    // Finder starts the editor with no word on how text is written, and Ruby
    // and Perl among others then take it for ASCII.
    #[cfg(target_os = "macos")]
    if !["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|name| std::env::var_os(name).is_some_and(|said| !said.is_empty())) {
        command.env("LC_CTYPE", "UTF-8");
    }
    #[cfg(windows)]
    windows::without_window(&mut command);
    command
}

/// A program that is running, and with it whatever it starts: npm's tools are
/// a script that runs `node`, and stopping the script stops nothing.
pub struct Running {
    child: Child,
    #[cfg(windows)]
    job: Option<windows::Job>,
    /// Whether it is the first of a process group, with all it starts in it.
    #[cfg(unix)]
    leads_group: bool,
    #[cfg(unix)]
    _minder: Option<Minder>,
}

/// What ends a program, and all it started, once the editor is gone however it
/// went: it waits on a pipe that closes with us. Dropped, it ends nothing.
#[cfg(unix)]
struct Minder(Child);

#[cfg(unix)]
impl Minder {
    /// `pid` is the first of a process group of its own.
    fn of(pid: u32) -> std::io::Result<Minder> {
        use std::os::unix::process::CommandExt;
        // Not `quiet`, which may wait for the login shell. In a group of its own
        // too: what ends the editor from a terminal is said to its whole group.
        let child = bare("/bin/sh")
            .args(["-c", r#"read -r _; kill -s KILL -- "-$1""#, "sh", &pid.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Minder(child))
    }
}

#[cfg(unix)]
impl Drop for Minder {
    fn drop(&mut self) {
        // Before its pipe closes, or it would do what it is there for.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    /// What it leaves running when it ends stays: a formatter's daemon and
    /// git's own upkeep are meant to.
    pub fn start(command: &mut Command) -> std::io::Result<Running> {
        Running::begin(command, false)
    }

    /// As [`start`](Self::start), but nothing it started outlives the editor,
    /// however that ends; nor this value, on Windows.
    pub fn start_owned(command: &mut Command) -> std::io::Result<Running> {
        Running::begin(command, true)
    }

    fn begin(command: &mut Command, is_owned: bool) -> std::io::Result<Running> {
        #[cfg(unix)]
        if is_owned {
            std::os::unix::process::CommandExt::process_group(command, 0);
        }
        let child = command.spawn()?;
        #[cfg(unix)]
        let minder = is_owned
            .then(|| Minder::of(child.id()))
            .and_then(|minder| minder.inspect_err(|why| eprintln!("{} may outlive the editor: {why}", command.get_program().display())).ok());
        #[cfg(windows)]
        let job = windows::Job::holding(&child, is_owned)
            .inspect_err(|why| eprintln!("only {} itself can be stopped: {why}", command.get_program().display()))
            .ok();
        Ok(Running {
            child,
            #[cfg(windows)]
            job,
            #[cfg(unix)]
            leads_group: is_owned,
            #[cfg(unix)]
            _minder: minder,
        })
    }

    /// Ask it and everything it started to stop, as Ctrl+C in a terminal does.
    /// It may not: that is what [`kill_all`](Self::kill_all) is for.
    fn ask(&self) {
        #[cfg(unix)]
        signal_all(self.id(), rustix::process::Signal::TERM);
        // It has gone already, or has no console: it is killed when its time is up.
        #[cfg(windows)]
        if let Err(why) = windows::interrupt(self.id()) {
            eprintln!("not interrupted: {why}");
        }
    }

    /// End it and everything it started, at once.
    pub fn kill_all(&mut self) {
        // What an ended one started is still in its job, and nowhere else.
        #[cfg(windows)]
        if self.job.as_ref().is_some_and(|job| job.kill().is_ok()) {
            return;
        }
        #[cfg(unix)]
        if self.has_ended().is_some() {
            signal_all(self.id(), rustix::process::Signal::KILL);
            // Of one that has ended, what it started is told by its group alone.
            if let Some(group) = process_id(self.id()).filter(|_| self.leads_group) {
                // It may be empty, which is what is wanted.
                let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
            }
        }
        // Refused only for one that has ended.
        let _ = self.child.kill();
    }

    /// Whether it has ended, looked at without taking its end: until that is done
    /// no other process or group can be given its number. `None` once it is.
    #[cfg(unix)]
    fn has_ended(&self) -> Option<bool> {
        use rustix::process::{waitid, WaitId, WaitIdOptions};
        let look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        waitid(WaitId::Pid(process_id(self.id())?), look).ok().map(|ended| ended.is_some())
    }

    #[cfg(all(test, unix))]
    pub fn wait_with_output(self) -> std::io::Result<std::process::Output> {
        self.child.wait_with_output()
    }
}

impl std::ops::Deref for Running {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.child
    }
}

impl std::ops::DerefMut for Running {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.child
    }
}

/// What an executable's name may end in here, best first.
pub const ENDINGS: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat"] } else { &[""] };

/// The file `program` names in a folder, under one of these endings.
pub fn executable_in(dir: &Path, program: &str, endings: &[&str]) -> Option<PathBuf> {
    endings
        .iter()
        // A name that already has its ending is that file.
        .map(|ending| match program.ends_with(ending) {
            true => dir.join(program),
            false => dir.join(format!("{program}{ending}")),
        })
        .find(|path| path.is_file() && !is_a_stand_in(path))
}

#[cfg(windows)]
use windows::only_opens_the_store as is_a_stand_in;

/// Without Apple's tools, what a Mac has under their names, `git` and `python3`
/// among them, only asks in a window whether to install them.
#[cfg(target_os = "macos")]
fn is_a_stand_in(path: &Path) -> bool {
    path.starts_with("/usr/bin") && !has_developer_tools() && asks_for_developer_tools(path)
}

/// Whether there are any, where the stand-ins themselves look.
#[cfg(target_os = "macos")]
fn has_developer_tools() -> bool {
    std::env::var_os("DEVELOPER_DIR").is_some()
        || ["/var/db/xcode_select_link", "/Applications/Xcode.app", "/Library/Developer/CommandLineTools/usr/bin"].iter().any(|at| Path::new(at).exists())
}

/// Each is the same small program, told from others by the library it uses.
#[cfg(target_os = "macos")]
fn asks_for_developer_tools(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|program| memchr::memmem::find(&program, b"libxcselect").is_some())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn is_a_stand_in(_: &Path) -> bool {
    false
}

/// Git, or that there is none.
pub fn git() -> std::io::Result<Command> {
    match cfg!(target_os = "macos") {
        true => on_path("git").map(quiet).ok_or_else(|| std::io::ErrorKind::NotFound.into()),
        false => Ok(quiet("git")),
    }
}

/// Where `PATH` has a program of this name. Windows itself looks for `.exe`
/// alone, and npm and the like install a `.cmd`.
pub fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&search_path()).find_map(|dir| executable_in(&dir, program, ENDINGS))
}

/// The program a path names, its ending left out or not.
pub fn whole(path: &Path) -> Option<PathBuf> {
    if path.is_file() {
        return Some(path.to_path_buf());
    }
    executable_in(path.parent()?, path.file_name()?.to_str()?, ENDINGS)
}

/// The words of a command line. Quotes keep what has spaces in it together,
/// and a `\` is only ever itself: it is in every path on Windows.
pub fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(open) if c == open => quote = None,
            // An apostrophe inside a word is somebody's name in a path.
            None if c == '"' || (c == '\'' && word.is_none()) => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            None if c.is_whitespace() => words.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

/// What an install runs, by the name it goes by on this machine; asks the
/// disk. On Windows
/// Python has several, of which an installation has some, and the `tar` found
/// first may be Git's, which reads no zip and takes `C:` for another computer.
pub fn installer(name: &str) -> String {
    if !cfg!(windows) {
        return name.into();
    }
    match name {
        "python3" => ["py", "python", "python3"].into_iter().find(|name| on_path(name).is_some()).unwrap_or("py").into(),
        "tar" => {
            let system = std::env::var_os("SystemRoot").map(|root| Path::new(&root).join("System32").join("tar.exe"));
            system.filter(|tar| tar.is_file()).map_or_else(|| name.into(), |tar| tar.to_string_lossy().into_owned())
        }
        _ => name.into(),
    }
}

/// Lines said by each of its streams. A progress bar per file must not turn
/// into a document the size of the package being downloaded.
const MAX_LINES: usize = 400;

/// How often a child is looked in on: often enough that Cancel feels like a
/// button, rarely enough to be nothing at all on a run that takes a minute.
const TICK: Duration = Duration::from_millis(30);

/// How long a program has to go once it is asked to.
const GRACE: Duration = Duration::from_secs(2);

/// Wait for a child, or for `cancel` and then for it to go.
///
/// Asked to go before it is killed, as Ctrl+C in a terminal asks: git takes a
/// half-made clone and its lock files with it when it is let.
pub fn wait(child: &mut Running, cancel: &AtomicBool) -> std::io::Result<ExitStatus> {
    let mut asked: Option<Instant> = None;
    loop {
        match asked {
            None if cancel.load(Ordering::Relaxed) => {
                child.ask();
                asked = Some(Instant::now());
            }
            Some(at) if at.elapsed() > GRACE => child.kill_all(),
            _ => {}
        }
        // Before its end is taken, after which its group cannot be told.
        #[cfg(unix)]
        if asked.is_some() && child.leads_group && child.has_ended() == Some(true) {
            child.kill_all();
        }
        match child.try_wait()? {
            Some(status) => {
                // It went, and what did not go with it still holds its output.
                if asked.is_some() {
                    child.kill_all();
                }
                return Ok(status);
            }
            None => std::thread::sleep(TICK),
        }
    }
}

/// Run a program to its end or until `cancel`, the command itself being the
/// first thing said. In `dir`, where one is given.
pub fn run(argv: &[&str], env: &[(String, String)], dir: Option<&Path>, cancel: &AtomicBool, say: impl Fn(String) + Sync) -> Result<(), String> {
    let (name, args) = argv.split_first().ok_or("nothing to run")?;
    let name = &installer(name);
    say(format!("$ {}", [&[name.as_str()], args].concat().join(" ")));
    let mut command = quiet(on_path(name).unwrap_or_else(|| name.into()));
    command
        .args(args)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let mut child = Running::start(&mut command)
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => format!("{name} is not installed"),
            _ => err.to_string(),
        })?;
    let streams = [
        child.stdout.take().map(|out| Box::new(out) as Box<dyn Read + Send>),
        child.stderr.take().map(|err| Box::new(err) as Box<dyn Read + Send>),
    ];
    let (tx, said) = crossbeam_channel::unbounded();
    // Both read, and to their end: a full pipe blocks the child, a closed one kills it.
    for stream in streams.into_iter().flatten() {
        let tx = tx.clone();
        // Nobody left to tell: what it left running still talks.
        crate::workers::start("program", move || lines(stream, |line| _ = tx.send(line)));
    }
    drop(tx);
    let ended = std::thread::scope(|scope| {
        let waiter = std::thread::Builder::new().spawn_scoped(scope, || wait(&mut child, cancel))?;
        let mut over: Option<Instant> = None;
        loop {
            match said.recv_timeout(TICK) {
                Ok(line) => say(line),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            }
            // What it left running may hold its output open for as long as that runs.
            if waiter.is_finished() && (cancel.load(Ordering::Relaxed) || over.get_or_insert_with(Instant::now).elapsed() > GRACE) {
                break;
            }
        }
        Ok(waiter.join().unwrap_or_else(|_| Err(std::io::Error::other("it could not be waited for"))))
    });
    // Not waited for by anybody: it does not go on by itself.
    let ended = ended.unwrap_or_else(|why: std::io::Error| {
        child.kill_all();
        child.wait().and(Err(why))
    });
    match ended {
        _ if cancel.load(Ordering::Relaxed) => Err("stopped".to_string()),
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{name} {status}")),
        Err(err) => Err(err.to_string()),
    }
}

#[cfg(unix)]
fn process_id(id: u32) -> Option<rustix::process::Pid> {
    i32::try_from(id).ok().and_then(rustix::process::Pid::from_raw)
}

/// Read what a program says, on a thread for each of its pipes, so that neither
/// fills and holds it. One nobody can read is ended.
pub fn readers<T: Send + 'static>(child: &mut Running, read: impl Fn(Box<dyn Read + Send>) -> T + Clone + Send + 'static) -> std::io::Result<Vec<std::thread::JoinHandle<T>>> {
    let pipes = [
        child.stdout.take().map(|out| Box::new(out) as Box<dyn Read + Send>),
        child.stderr.take().map(|err| Box::new(err) as Box<dyn Read + Send>),
    ];
    let begin = |pipe| {
        let read = read.clone();
        std::thread::Builder::new().spawn(move || read(pipe))
    };
    let readers: std::io::Result<Vec<_>> = pipes.into_iter().flatten().map(begin).collect();
    readers.or_else(|why| {
        child.kill_all();
        child.wait().and(Err(why))
    })
}

/// Wait for what a program said to be read, once it has ended, and not once
/// `cancel` is set. What it left running may hold its output open for as long as
/// that runs, so it is only given a while; `None` when that was not enough.
pub fn read_out<T>(readers: Vec<std::thread::JoinHandle<T>>, cancel: &AtomicBool) -> Option<Vec<T>> {
    let until = Instant::now() + GRACE;
    while readers.iter().any(|reader| !reader.is_finished()) {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    readers.into_iter().map(|reader| reader.join().ok()).collect()
}

/// Tell a program and everything it started: git's transports, a hook and what
/// it runs, outlive git alone.
#[cfg(unix)]
fn signal_all(pid: u32, signal: rustix::process::Signal) {
    use rustix::process::kill_process;
    for pid in std::iter::once(pid).chain(started_by(pid)) {
        // One that has gone already is what was wanted.
        if let Some(pid) = process_id(pid) {
            let _ = kill_process(pid, signal);
        }
    }
}

/// Every process below `pid`, as `ps` lists them.
#[cfg(unix)]
fn started_by(pid: u32) -> Vec<u32> {
    let Ok(listed) = bare("ps").args(["-A", "-o", "pid=,ppid="]).stdin(Stdio::null()).output() else {
        return Vec::new();
    };
    let listed = String::from_utf8_lossy(&listed.stdout);
    let pairs: Vec<(u32, u32)> = listed
        .lines()
        .filter_map(|line| {
            let mut ids = line.split_whitespace().map(|id| id.parse().ok());
            Some((ids.next()??, ids.next()??))
        })
        .collect();
    let mut below = vec![pid];
    let mut at = 0;
    while let Some(&parent) = below.get(at) {
        below.extend(pairs.iter().filter(|(_, by)| *by == parent).map(|(id, _)| id));
        at += 1;
    }
    below.split_off(1)
}

fn lines(stream: impl Read, say: impl Fn(String)) {
    let mut stream = BufReader::new(stream);
    let mut line = Vec::new();
    let mut said = 0;
    while stream.read_until(b'\n', &mut line).is_ok_and(|read| read > 0) {
        said += 1;
        match said.cmp(&MAX_LINES) {
            std::cmp::Ordering::Less => say(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string()),
            std::cmp::Ordering::Equal => say("…".to_string()),
            std::cmp::Ordering::Greater => {}
        }
        line.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_line_is_words() {
        for (line, wanted) in [
            (r"gopls -v  serve ", vec!["gopls", "-v", "serve"]),
            (r#""C:\Program Files\x\y.exe" --stdio"#, vec![r"C:\Program Files\x\y.exe", "--stdio"]),
            (r#"C:\tools\ --at="a b"c 'd e'"#, vec![r"C:\tools\", "--at=a bc", "d e"]),
            (r"C:\Users\O'Brien\x.exe -a", vec![r"C:\Users\O'Brien\x.exe", "-a"]),
            (r#"a "" "it's""#, vec!["a", "", "it's"]),
            (r#"a "b c"#, vec!["a", "b c"]),
            ("  ", vec![]),
        ] {
            assert_eq!(words(line), wanted, "{line}");
        }
    }

    /// Named without its ending, as npm's are on every other system.
    #[test]
    fn a_program_is_found_by_a_path_without_its_ending() {
        let root = crate::testing::temp_path("whole");
        std::fs::create_dir_all(root.join("folder")).unwrap();
        let program = root.join(format!("server{}", ENDINGS.last().unwrap()));
        std::fs::write(&program, "").unwrap();
        assert_eq!(whole(&root.join("server")), Some(program.clone()));
        assert_eq!(whole(&program), Some(program));
        assert_eq!((whole(&root.join("none")), whole(&root.join("folder")), whole(Path::new("/"))), (None, None, None));
    }

    #[cfg(windows)]
    #[test]
    fn an_install_unpacks_with_the_tar_of_windows() {
        assert!(installer("tar").to_lowercase().ends_with(r"system32\tar.exe"));
        assert!(installer("python3").starts_with("py"));
        assert_eq!(installer("npm"), "npm");
    }

    #[test]
    fn a_program_is_found_under_the_endings_of_the_platform() {
        let dir = crate::testing::temp_root().join("murci-endings");
        std::fs::create_dir_all(&dir).unwrap();
        // What npm leaves: a script for a shell, and one for Windows.
        for name in ["server", "server.cmd"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let windows = &[".exe", ".cmd", ".bat"];
        assert_eq!(executable_in(&dir, "server", windows), Some(dir.join("server.cmd")));
        assert_eq!(executable_in(&dir, "server.cmd", windows), Some(dir.join("server.cmd")));
        assert_eq!(executable_in(&dir, "server", &[""]), Some(dir.join("server")));
        assert_eq!(executable_in(&dir, "absent", windows), None);
    }

    #[cfg(unix)]
    #[test]
    fn stopping_a_program_stops_what_it_started() {
        let mut child = Command::new("sh").args(["-c", "sh -c 'sleep 60; true'; true"]).spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while started_by(child.id()).len() < 2 {
            assert!(std::time::Instant::now() < until, "it started nothing");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let below = started_by(child.id());
        signal_all(child.id(), rustix::process::Signal::TERM);
        assert!(!child.wait().unwrap().success());
        let gone = |pid: u32| rustix::process::Pid::from_raw(pid as i32).is_none_or(|pid| rustix::process::test_kill_process(pid).is_err());
        while !below.iter().all(|pid| gone(*pid)) {
            assert!(std::time::Instant::now() < until, "something was left running");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A server that ended and left something running, which its group tells.
    #[cfg(unix)]
    #[test]
    fn what_an_ended_one_started_is_killed_with_it() {
        let runs = |pid: i32| rustix::process::Pid::from_raw(pid).is_some_and(|pid| rustix::process::test_kill_process(pid).is_ok());
        for by_wait in [false, true] {
            let mut command = bare("sh");
            command.args(["-c", "sleep 60 >/dev/null 2>&1 & echo $!"]).stdout(Stdio::piped());
            let mut child = Running::start_owned(&mut command).unwrap();
            let mut said = String::new();
            child.stdout.take().unwrap().read_to_string(&mut said).unwrap();
            let left: i32 = said.trim().parse().unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            while child.has_ended() != Some(true) {
                assert!(Instant::now() < until, "it did not end");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(runs(left), "it was left running");
            match by_wait {
                true => _ = wait(&mut child, &AtomicBool::new(true)).unwrap(),
                false => child.kill_all(),
            }
            while runs(left) {
                assert!(Instant::now() < until, "it runs still");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Something left running with the output of what started it is not waited
    /// for, and what was said before is heard.
    #[cfg(unix)]
    #[test]
    fn a_program_is_over_when_it_ends() {
        let since = Instant::now();
        let heard = std::sync::Mutex::new(Vec::new());
        let script = "sleep 30 & echo $!; echo done";
        run(&["sh", "-c", script], &[], None, &AtomicBool::new(false), |line| heard.lock().unwrap().push(line)).unwrap();
        assert!(since.elapsed() < Duration::from_secs(20));
        let heard = heard.into_inner().unwrap();
        assert_eq!(heard.last().map(String::as_str), Some("done"));
        signal_all(heard[1].parse().unwrap(), rustix::process::Signal::KILL);

        let (hold, held) = crossbeam_channel::bounded::<()>(0);
        let reader = std::thread::spawn(move || held.recv().is_ok());
        assert!(read_out(vec![reader], &AtomicBool::new(true)).is_none());
        drop(hold);
        assert_eq!(read_out(vec![std::thread::spawn(|| 3)], &AtomicBool::new(false)), Some(vec![3]));
    }

    /// Killed, the editor says goodbye to nobody.
    #[cfg(unix)]
    #[test]
    fn what_is_owned_ends_with_the_editor() {
        let mut editor = bare(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--nocapture", "workers::program::tests::the_editor_that_is_killed"])
            .env(KILLED, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut out = BufReader::new(editor.stdout.take().unwrap()).lines();
        let mut said = || out.find_map(|line| line.unwrap().split_once("runs as ").and_then(|(_, pid)| pid.trim().parse::<i32>().ok())).unwrap();
        let pids = [said(), said()].map(|pid| rustix::process::Pid::from_raw(pid).unwrap());
        let runs = |pid: &rustix::process::Pid| rustix::process::test_kill_process(*pid).is_ok();
        assert!(pids.iter().all(runs), "they run while it does");
        editor.kill().unwrap();
        editor.wait().unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while pids.iter().any(runs) {
            assert!(Instant::now() < until, "something was left running");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    const KILLED: &str = "THE_EDITOR_THAT_IS_KILLED";

    /// Run as a process of its own: one that reads no input, and one it started.
    #[cfg(unix)]
    #[test]
    #[ignore = "is no test: `what_is_owned_ends_with_the_editor` runs it"]
    fn the_editor_that_is_killed() {
        if std::env::var_os(KILLED).is_some() {
            let script = r#"sleep 60 & echo "runs as $!"; echo "runs as $$"; wait"#;
            let mut running = Running::start_owned(bare("sh").args(["-c", script]).stdin(Stdio::piped())).unwrap();
            running.wait().unwrap();
        }
    }

    /// One that is over is not watched any more, and nothing else ends for it.
    #[cfg(unix)]
    #[test]
    fn nothing_minds_a_program_that_is_let_go() {
        let running = Running::start_owned(bare("sleep").arg("60").stdin(Stdio::null())).unwrap();
        let minder = running._minder.as_ref().unwrap().0.id() as i32;
        let Running { mut child, _minder, .. } = running;
        drop(_minder);
        assert!(rustix::process::test_kill_process(rustix::process::Pid::from_raw(minder).unwrap()).is_err(), "still there");
        std::thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none(), "it was ended");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// A script that runs a program that runs for a minute, each with the same
    /// output, as npm's tools are.
    fn a_script() -> Command {
        #[cfg(unix)]
        let (shell, args) = ("sh", ["-c", "sh -c 'echo up; sleep 60; true'; true"]);
        #[cfg(windows)]
        let (shell, args) = ("cmd", ["/C", "cmd /C ping -n 60 127.0.0.1"]);
        let mut command = quiet(shell);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped());
        command
    }

    /// Its output once it says something, by when all of it is running.
    fn once_up(running: &mut Running) -> std::process::ChildStdout {
        let mut out = running.stdout.take().unwrap();
        out.read_exact(&mut [0; 2]).unwrap();
        out
    }

    /// Whether everything holding this output has let go of it, in time.
    fn ends(mut out: std::process::ChildStdout, within: Duration) -> bool {
        let (done, wait) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            let read = out.read_to_end(&mut Vec::new());
            let _ = done.send(read.is_ok());
        });
        wait.recv_timeout(within).unwrap_or(false)
    }

    #[test]
    fn killing_a_program_kills_what_it_started() {
        for start in [Running::start, Running::start_owned] {
            let mut running = start(&mut a_script()).unwrap();
            let out = once_up(&mut running);
            running.kill_all();
            assert!(ends(out, Duration::from_secs(20)), "something was left running");
            assert!(!running.wait().unwrap().success());
            // Ended already, it is no harm to say so again.
            running.kill_all();
        }
    }

    #[test]
    fn a_program_called_off_goes_with_what_it_started() {
        let mut running = Running::start(&mut a_script()).unwrap();
        let out = once_up(&mut running);
        let begun = Instant::now();
        wait(&mut running, &AtomicBool::new(true)).unwrap();
        assert!(ends(out, Duration::from_secs(20)), "something was left running");
        assert!(begun.elapsed() < Duration::from_secs(30));
    }

    /// A daemon a formatter starts is there for the next time.
    #[test]
    fn what_a_program_leaves_running_when_it_ends_stays() {
        #[cfg(unix)]
        let (shell, args) = ("sh", ["-c", "sh -c 'echo up; sleep 60; true' & exit 0"]);
        #[cfg(windows)]
        let (shell, args) = ("cmd", ["/C", "start /B ping -n 60 127.0.0.1"]);
        let mut running = Running::start(quiet(shell).args(args).stdin(Stdio::null()).stdout(Stdio::piped())).unwrap();
        let out = once_up(&mut running);
        assert!(running.wait().unwrap().success());
        drop(running);
        assert!(!ends(out, Duration::from_secs(1)), "it went with what started it");
    }

    /// Called off in the middle, git takes its lock with it: left behind, it
    /// would refuse every commit after.
    #[test]
    fn git_called_off_leaves_no_lock() {
        let root = crate::testing::temp_path("called-off");
        std::fs::create_dir_all(&root).unwrap();
        let git = |args: &[&str]| quiet("git").arg("-C").arg(&root).args(args).output().is_ok_and(|out| out.status.success());
        if !git(&["init", "-q"]) {
            return;
        }
        for (key, value) in [("user.name", "t"), ("user.email", "t@e"), ("commit.gpgsign", "false"), ("core.hooksPath", ".git/hooks")] {
            assert!(git(&["config", key, value]));
        }
        std::fs::write(root.join("a"), "one").unwrap();
        assert!(git(&["add", "a"]) && git(&["commit", "-qm", "first"]));
        std::fs::write(root.join("a"), "two").unwrap();
        let hook = root.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        std::fs::write(&hook, "#!/bin/sh\necho up >&2\nsleep 60\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let lock = root.join(".git/index.lock");
        let (going, was_locked) = (AtomicBool::new(false), AtomicBool::new(false));
        let folder = root.to_string_lossy();
        let ended = run(&["git", "-C", &folder, "commit", "-qam", "second"], &[], None, &going, |line| {
            if line == "up" {
                was_locked.store(lock.exists(), Ordering::Relaxed);
                going.store(true, Ordering::Relaxed);
            }
        });
        assert_eq!(ended.unwrap_err(), "stopped");
        assert!(was_locked.load(Ordering::Relaxed), "git held no lock to leave behind");
        assert!(!lock.exists(), "its lock was left behind");
    }

    /// One that will not hear of it is ended when its time is up.
    #[cfg(unix)]
    #[test]
    fn a_program_that_does_not_listen_is_ended() {
        let deaf = "trap '' TERM; echo up; while :; do sleep 1; done";
        let mut running = Running::start(quiet("sh").args(["-c", deaf]).stdout(Stdio::piped())).unwrap();
        let out = once_up(&mut running);
        let begun = Instant::now();
        assert!(!wait(&mut running, &AtomicBool::new(true)).unwrap().success());
        assert!(begun.elapsed() >= GRACE, "it was not given its time");
        assert!(ends(out, Duration::from_secs(20)), "something was left running");
    }

    /// A window of its own is what a program started any other way is given on
    /// Windows, and it is not seen from a test there either.
    #[test]
    fn no_program_is_started_where_it_could_show_a_window() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        // Starts what the user is to see, this program again, and this one.
        let known = ["workers/os.rs", "main.rs", "workers/program.rs", "workers/program/windows.rs"].map(|file| src.join(file));
        let mut stack = vec![src];
        let mut strays = Vec::new();
        while let Some(dir) = stack.pop() {
            for path in std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().is_none_or(|ending| ending != "rs") || known.contains(&path) {
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.lines().take_while(|line| !(line.starts_with("mod tests") || line.starts_with("mod safety")));
                let is_test = path.ends_with("tests.rs") || path.ends_with("hygiene.rs") || path.ends_with("safety.rs");
                strays.extend(code.enumerate().filter(|(_, line)| !is_test && line.contains("Command::new(")).map(|(at, _)| format!("{}:{}", path.display(), at + 1)));
            }
        }
        assert!(strays.is_empty(), "start these with `program::quiet`:\n{}", strays.join("\n"));
    }

    /// Started from Finder there is no word on it, and from a terminal the
    /// user's own word stays.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_program_is_told_that_text_is_utf8() {
        let asked = quiet("true");
        let ours = asked.get_envs().find(|(name, _)| *name == "LC_CTYPE").and_then(|(_, said)| said);
        let is_said = ["LC_ALL", "LC_CTYPE", "LANG"].iter().any(|name| std::env::var_os(name).is_some_and(|said| !said.is_empty()));
        assert_eq!(ours.is_some(), !is_said);
        let charset = quiet("locale").arg("charmap").output().unwrap();
        assert_eq!(String::from_utf8_lossy(&charset.stdout).trim(), "UTF-8");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn what_only_offers_apples_tools_is_told_from_a_program() {
        let of = |name: &str| asks_for_developer_tools(&Path::new("/usr/bin").join(name));
        assert!(of("git") && of("python3") && of("clang"));
        assert!(!of("ssh") && !of("osascript") && !of("no-such-program"));
        let has = std::process::Command::new("xcode-select").arg("-p").output().unwrap().status.success();
        assert_eq!(has_developer_tools(), has);
        assert_eq!(executable_in(Path::new("/usr/bin"), "git", ENDINGS).is_some(), has);
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use crate::workers::program::windows::{interrupt, interrupt_console_of, INTERRUPT};
        use windows_sys::Win32::System::Console::{GetConsoleWindow, SetConsoleCtrlHandler};

        /// A program from the Store is one, and the Python that only opens it is not.
        #[test]
        fn a_python_that_only_opens_the_store_is_none() {
            use std::os::windows::fs::OpenOptionsExt;
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_REPARSE_POINT, SystemServices::IO_REPARSE_TAG_APPEXECLINK};
            let stand_in = |at: &Path, target: &str| {
                let said = format!("Some.Package_1\0Some.Package_1!App\0{target}\00\0");
                let mut body = 3u32.to_le_bytes().to_vec();
                body.extend(said.encode_utf16().flat_map(u16::to_le_bytes));
                let mut data = IO_REPARSE_TAG_APPEXECLINK.to_le_bytes().to_vec();
                data.extend((body.len() as u32).to_le_bytes());
                data.extend(body);
                let file = std::fs::OpenOptions::new().write(true).create(true).truncate(false).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(at).unwrap();
                let mut written = 0;
                // SAFETY: the handle is open, and the size is the buffer's.
                let done = unsafe {
                    DeviceIoControl(file.as_raw_handle(), FSCTL_SET_REPARSE_POINT, data.as_ptr().cast(), data.len() as u32, std::ptr::null_mut(), 0, &mut written, std::ptr::null_mut())
                };
                assert_ne!(done, 0, "{}", std::io::Error::last_os_error());
            };
            let dir = crate::testing::temp_path("from the store");
            std::fs::create_dir_all(&dir).unwrap();
            stand_in(&dir.join("python.exe"), r"C:\Program Files\WindowsApps\Installer\AppInstallerPythonRedirector.exe");
            stand_in(&dir.join("pwsh.exe"), r"C:\Program Files\WindowsApps\PowerShell\pwsh.exe");
            std::fs::write(dir.join("empty.exe"), "").unwrap();
            assert_eq!(executable_in(&dir, "python", ENDINGS), None);
            // One of another kind beside it is still found.
            std::fs::write(dir.join("python.cmd"), "").unwrap();
            for (name, file) in [("python", "python.cmd"), ("pwsh", "pwsh.exe"), ("empty", "empty.exe")] {
                assert_eq!(executable_in(&dir, name, ENDINGS), Some(dir.join(file)));
            }
            crate::workers::delete::dir_all(&dir).unwrap();
        }

        /// Run as a process of its own, by `interrupt`.
        #[test]
        #[ignore = "is no test: `interrupt` runs it"]
        fn the_helper_that_interrupts() {
            if let Ok(pid) = std::env::var(INTERRUPT) {
                assert!(interrupt_console_of(pid.parse().unwrap()));
            }
        }

        /// Asked, and not killed: git is to take its lock files with it.
        #[test]
        fn a_program_can_be_interrupted() {
            // One started with Ctrl+C ignored hands that on, and the machine
            // this runs on may have started us so.
            // SAFETY: only says that this process listens to Ctrl+C.
            unsafe { SetConsoleCtrlHandler(None, 0) };
            let mut running = Running::start(quiet("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::piped())).unwrap();
            let out = once_up(&mut running);
            interrupt(running.id()).unwrap();
            assert!(ends(out, Duration::from_secs(20)), "it was not interrupted");
            running.wait().unwrap();
        }

        #[test]
        fn a_server_let_go_of_takes_what_it_started_along() {
            let mut running = Running::start_owned(&mut a_script()).unwrap();
            let out = once_up(&mut running);
            drop(running);
            assert!(ends(out, Duration::from_secs(20)), "something was left running");
        }

        #[test]
        fn a_program_let_go_of_leaves_what_it_started() {
            let mut running = Running::start(&mut a_script()).unwrap();
            let out = once_up(&mut running);
            let again = Running { child: running.child, job: None };
            drop(running.job);
            assert!(!ends(out, Duration::from_secs(2)), "it went with the job");
            // Nothing holds it by now: it goes by itself when its minute is up.
            drop(again);
        }

        /// Run as a process of its own, by the test below.
        #[test]
        #[ignore = "is no test: the one of windows runs it"]
        fn the_program_that_says_whether_it_has_a_window() {
            // SAFETY: a plain question about this process.
            assert!(unsafe { GetConsoleWindow() }.is_null());
        }

        #[test]
        fn a_program_is_given_no_window() {
            let asked = "workers::program::tests::windows::the_program_that_says_whether_it_has_a_window";
            let out = quiet(std::env::current_exe().unwrap()).args(["--ignored", "--exact", asked]).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
            assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
        }
    }

    /// Bytes that are no text, and more than is shown: it still runs to its end.
    #[cfg(unix)]
    #[test]
    fn a_program_is_heard_to_its_end_whatever_it_says() {
        let said = std::sync::Mutex::new(Vec::new());
        let script = "printf 'caf\\351\\n'; i=0; while [ $i -lt 20000 ]; do echo \"line $i\"; i=$((i+1)); done; exit 0";
        let going = AtomicBool::new(false);
        run(&["sh", "-c", script], &[], None, &going, |line| said.lock().unwrap().push(line)).unwrap();
        let said = said.into_inner().unwrap();
        assert_eq!(&said[1..3], ["caf\u{fffd}", "line 0"]);
        assert_eq!(said.len(), 1 + MAX_LINES);
        assert!(run(&["sh", "-c", "exit 3"], &[], None, &going, |_| {}).unwrap_err().contains('3'));
        assert_eq!(run(&["murci-no-such-program"], &[], None, &going, |_| {}).unwrap_err(), "murci-no-such-program is not installed");
        // Called off, with something it started still holding its output.
        let begun = Instant::now();
        let stopped = run(&["sh", "-c", "echo up; sleep 60; true"], &[], None, &going, |line| going.store(line == "up", Ordering::Relaxed));
        assert_eq!(stopped.unwrap_err(), "stopped");
        assert!(begun.elapsed() < Duration::from_secs(30));
    }
}
