//! Finding a program and running it with its output handed over as it comes.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// Run a program to its end, the command itself being the first thing said.
pub fn run(argv: &[&str], env: &[(String, String)], say: impl Fn(String) + Sync) -> Result<(), String> {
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
    std::thread::scope(|scope| {
        for stream in streams.into_iter().flatten() {
            scope.spawn(|| lines(stream, &say));
        }
    });
    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{name} {status}")),
        Err(err) => Err(err.to_string()),
    }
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

    /// Bytes that are no text, and more than is shown: it still runs to its end.
    #[cfg(unix)]
    #[test]
    fn a_program_is_heard_to_its_end_whatever_it_says() {
        let said = std::sync::Mutex::new(Vec::new());
        let script = "printf 'caf\\351\\n'; i=0; while [ $i -lt 20000 ]; do echo \"line $i\"; i=$((i+1)); done; exit 0";
        run(&["sh", "-c", script], &[], |line| said.lock().unwrap().push(line)).unwrap();
        let said = said.into_inner().unwrap();
        assert_eq!(&said[1..3], ["caf\u{fffd}", "line 0"]);
        assert_eq!(said.len(), 1 + MAX_LINES);
        assert!(run(&["sh", "-c", "exit 3"], &[], |_| {}).unwrap_err().contains('3'));
        assert_eq!(run(&["murci-no-such-program"], &[], |_| {}).unwrap_err(), "murci-no-such-program is not installed");
    }
}
