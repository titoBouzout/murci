//! The `PATH` of the user's login shell, for an editor the desktop started: a
//! Dock or a menu has none of what the shell's own files add to it.

use super::{bare, Running};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long a shell has to read its files and answer. Version managers are
/// slow, and one that asks something never answers.
const PATIENCE: Duration = Duration::from_secs(5);

/// What the shell says, asked once. Nothing when a terminal started the editor:
/// its shell has had its say already.
pub fn path() -> Option<&'static OsStr> {
    static SAID: OnceLock<Option<OsString>> = OnceLock::new();
    let said = SAID.get_or_init(|| {
        let by_terminal = std::env::var_os("TERM").is_some_and(|term| term != "dumb" && term != "linux");
        if cfg!(test) || by_terminal {
            return None;
        }
        let shell = std::env::var_os("SHELL")?;
        let said = ask(Path::new(&shell), PATIENCE);
        if said.is_none() {
            complain!("{} did not say its PATH", shell.display());
        }
        said
    });
    said.as_deref()
}

/// The shell's folders, then those of `own` it does not have.
pub fn joined(shells: &OsStr, own: &OsStr) -> OsString {
    let mut folders: Vec<_> = std::env::split_paths(shells).collect();
    for folder in std::env::split_paths(own) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    std::env::join_paths(folders).unwrap_or_else(|_| own.to_os_string())
}

/// Ask a shell for its `PATH`, by a program every shell runs alike. It reads
/// the files of a login and of a terminal: which one says it is up to the user.
fn ask(shell: &Path, patience: Duration) -> Option<OsString> {
    let is_csh = shell.file_name().is_some_and(|name| name.as_bytes().ends_with(b"csh"));
    // Csh takes `-l` only by itself.
    let flags: &[&str] = if is_csh { &["-i", "-c"] } else { &["-l", "-i", "-c"] };
    let mut command = bare(shell);
    command
        .args(flags)
        .arg("printenv PATH")
        // What a shell's files start by themselves asks for one of these.
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = Running::start(&mut command).ok()?;
    let mut out = child.stdout.take()?;
    let (tell, heard) = std::sync::mpsc::channel();
    // Left to itself when the time is up: something the files started may hold
    // the pipe for as long as it runs.
    crate::workers::start("login", move || {
        let mut said = [0; 4096];
        while let Ok(read @ 1..) = out.read(&mut said) {
            if tell.send(said[..read].to_vec()).is_err() {
                return;
            }
        }
    });
    let end = Instant::now() + patience;
    let mut said = Vec::new();
    while Instant::now() < end {
        match heard.recv_timeout(super::TICK) {
            Ok(more) => said.extend(more),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            // Ended, with its answer in: what holds the pipe is somebody else.
            Err(_) if matches!(child.try_wait(), Ok(Some(_))) && answer(&said).is_some() => break,
            Err(_) => {}
        }
    }
    let said = answer(&said);
    if !matches!(child.try_wait(), Ok(Some(_))) {
        child.kill_all();
        let _ = child.wait();
    }
    said
}

/// The last whole line that is a list of folders: what the files print is
/// before it, and what a logout prints after.
fn answer(said: &[u8]) -> Option<OsString> {
    let end = said.iter().rposition(|byte| *byte == b'\n')?;
    said[..end]
        .rsplit(|byte| *byte == b'\n')
        .map(|line| OsString::from_vec(line.strip_suffix(b"\r").unwrap_or(line).to_vec()))
        .find(|line| line.as_bytes().starts_with(b"/") && std::env::split_paths(line).any(|folder| folder.join("env").is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A shell of our own, which runs `body` with the flags and what to run.
    fn shell(name: &str, body: &str) -> std::path::PathBuf {
        let dir = crate::testing::temp_path("shell");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn a_shell_says_its_path_among_whatever_else_it_says() {
        let long = Duration::from_secs(20);
        let path = "PATH=/opt/tools/bin:/usr/bin:/bin; export PATH";
        let said = Some(OsString::from("/opt/tools/bin:/usr/bin:/bin"));
        let noisy = shell("noisy", &format!("echo /welcome; {path}; shift 3; eval \"$1\"; echo bye"));
        assert_eq!(ask(&noisy, long), said);
        let csh = shell("tcsh", &format!("[ $# = 3 ] || exit 1; {path}; eval \"$3\""));
        assert_eq!(ask(&csh, long), said);
        let bytes = shell("bytes", "printf '/caf\\351:/usr/bin\\n'");
        assert_eq!(ask(&bytes, long), Some(OsString::from_vec(b"/caf\xe9:/usr/bin".to_vec())));
        // What its files leave running holds the pipe, and is not waited for.
        let daemon = shell("daemon", &format!("{path}; shift 3; eval \"$1\"; sleep 5 &"));
        let before = Instant::now();
        assert_eq!(ask(&daemon, long), said);
        assert!(before.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_shell_that_does_not_answer_is_given_up() {
        let before = Instant::now();
        assert_eq!(ask(&shell("asks", "sleep 30"), Duration::from_millis(300)), None);
        assert_eq!(ask(&shell("fails", "exit 1"), Duration::from_secs(20)), None);
        assert_eq!(ask(Path::new("/none/such"), Duration::from_secs(20)), None);
        assert!(before.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn the_shells_folders_come_first_and_none_is_lost() {
        let joined = joined(OsStr::new("/a:/usr/bin"), OsStr::new("/usr/bin:/b"));
        assert_eq!(joined, "/a:/usr/bin:/b");
    }
}
