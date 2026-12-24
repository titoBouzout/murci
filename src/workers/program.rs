//! Finding a program and running it with its output handed over as it comes.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
        .find(|path| path.is_file())
}

/// Where `PATH` has a program of this name. Windows itself looks for `.exe`
/// alone, and npm and the like install a `.cmd`.
pub fn on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| executable_in(&dir, program, ENDINGS))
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
pub fn wait(child: &mut Child, cancel: &AtomicBool) -> std::io::Result<ExitStatus> {
    let mut asked: Option<Instant> = None;
    loop {
        match asked {
            None if cancel.load(Ordering::Relaxed) => {
                stop_all(child.id());
                asked = Some(Instant::now());
            }
            Some(at) if at.elapsed() > GRACE => {
                let _ = child.kill();
            }
            _ => {}
        }
        match child.try_wait()? {
            Some(status) => return Ok(status),
            None => std::thread::sleep(TICK),
        }
    }
}

/// Run a program to its end or until `cancel`, the command itself being the
/// first thing said.
pub fn run(argv: &[&str], env: &[(String, String)], cancel: &AtomicBool, say: impl Fn(String) + Sync) -> Result<(), String> {
    let (name, args) = argv.split_first().ok_or("nothing to run")?;
    say(format!("$ {}", argv.join(" ")));
    let mut child = Command::new(on_path(name).unwrap_or_else(|| name.into()))
        .args(args)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => format!("{name} is not installed"),
            _ => err.to_string(),
        })?;
    let streams = [
        child.stdout.take().map(|out| Box::new(out) as Box<dyn Read + Send>),
        child.stderr.take().map(|err| Box::new(err) as Box<dyn Read + Send>),
    ];
    // Both read, and to their end: a full pipe blocks the child, a closed one kills it.
    let ended = std::thread::scope(|scope| {
        for stream in streams.into_iter().flatten() {
            scope.spawn(|| lines(stream, &say));
        }
        wait(&mut child, cancel)
    });
    match ended {
        _ if cancel.load(Ordering::Relaxed) => Err("stopped".to_string()),
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{name} {status}")),
        Err(err) => Err(err.to_string()),
    }
}

/// Ask a program and everything it started to stop: git's transports, a hook
/// and what it runs, outlive git alone.
pub fn stop_all(pid: u32) {
    #[cfg(unix)]
    {
        use rustix::process::{kill_process, Pid, Signal};
        for pid in std::iter::once(pid).chain(started_by(pid)) {
            // One that has gone already is what was wanted.
            if let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) {
                let _ = kill_process(pid, Signal::TERM);
            }
        }
    }
    // Said nothing about: the caller kills what is still there.
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Every process below `pid`, as `ps` lists them.
#[cfg(unix)]
fn started_by(pid: u32) -> Vec<u32> {
    let Ok(listed) = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).stdin(Stdio::null()).output() else {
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
        stop_all(child.id());
        assert!(!child.wait().unwrap().success());
        let gone = |pid: u32| rustix::process::Pid::from_raw(pid as i32).is_none_or(|pid| rustix::process::test_kill_process(pid).is_err());
        while !below.iter().all(|pid| gone(*pid)) {
            assert!(std::time::Instant::now() < until, "something was left running");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Bytes that are no text, and more than is shown: it still runs to its end.
    #[cfg(unix)]
    #[test]
    fn a_program_is_heard_to_its_end_whatever_it_says() {
        let said = std::sync::Mutex::new(Vec::new());
        let script = "printf 'caf\\351\\n'; i=0; while [ $i -lt 20000 ]; do echo \"line $i\"; i=$((i+1)); done; exit 0";
        let going = AtomicBool::new(false);
        run(&["sh", "-c", script], &[], &going, |line| said.lock().unwrap().push(line)).unwrap();
        let said = said.into_inner().unwrap();
        assert_eq!(&said[1..3], ["caf\u{fffd}", "line 0"]);
        assert_eq!(said.len(), 1 + MAX_LINES);
        assert!(run(&["sh", "-c", "exit 3"], &[], &going, |_| {}).unwrap_err().contains('3'));
        assert_eq!(run(&["murci-no-such-program"], &[], &going, |_| {}).unwrap_err(), "murci-no-such-program is not installed");
        // Called off, with something it started still holding its output.
        let begun = Instant::now();
        let stopped = run(&["sh", "-c", "echo up; sleep 60; true"], &[], &going, |line| going.store(line == "up", Ordering::Relaxed));
        assert_eq!(stopped.unwrap_err(), "stopped");
        assert!(begun.elapsed() < Duration::from_secs(30));
    }
}
