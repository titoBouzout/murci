//! Writing a file this user may not: this program is run once more by an
//! administrator, whom the system asks, to do that and nothing else.

use std::io;
use std::path::Path;

/// What the program is run again with: then the file that has the text, and the
/// one to write.
pub const WRITE: &str = "--write-as-administrator";

/// What a write that failed for no reason the system has a number for ends in.
const FAULT: i32 = if cfg!(windows) { 29 } else { 5 };

/// What that process does. Zero, or the error the system had for it.
pub fn write_for(text: &Path, path: &Path) -> i32 {
    // Heard by whoever waits: it was allowed.
    #[cfg(unix)]
    println!("{BEGUN}");
    let write = || {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        crate::disk::replace(path, |out| io::copy(&mut std::fs::File::open(text)?, out).map(|_| ()))
    };
    match write() {
        Ok(()) => 0,
        Err(why) => why.raw_os_error().filter(|code| *code != 0).unwrap_or(FAULT),
    }
}

#[cfg(windows)]
pub use super::windows::write_as_administrator as write;

/// Whether an administrator could do better than this process, and can be asked.
pub fn can_be_asked() -> bool {
    #[cfg(windows)]
    return !super::windows::is_administrator();
    #[cfg(unix)]
    return !rustix::process::geteuid().is_root() && crate::workers::program::on_path(ASKS).is_some();
}

#[cfg(unix)]
pub use unix::*;

#[cfg(unix)]
mod unix {
    use super::*;
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::process::{Command, Stdio};

    pub(super) const BEGUN: &str = "begun";

    /// The program that asks for an administrator's password.
    #[cfg(target_os = "macos")]
    pub(super) const ASKS: &str = "osascript";
    #[cfg(not(target_os = "macos"))]
    pub(super) const ASKS: &str = "pkexec";

    /// The script quotes each name itself, so none of them is ever read as code.
    #[cfg(target_os = "macos")]
    const SCRIPT: &str = "on run argv
set said to \"\"
repeat with one in argv
set said to said & quoted form of one & \" \"
end repeat
do shell script said with administrator privileges
end run";

    /// Have what is in `text` written in `path` by an administrator. `begun`
    /// once it has been allowed, for what it answers to be held while it is
    /// written; a Mac says nothing until it is over, so there it is never.
    pub fn write<T>(text: &Path, path: &Path, begun: impl FnOnce() -> T) -> io::Result<()> {
        write_by(&crate::launch::program()?, text, path, begun)
    }

    pub(super) fn write_by<T>(murci: &Path, text: &Path, path: &Path, begun: impl FnOnce() -> T) -> io::Result<()> {
        let mut asked = crate::workers::program::quiet(ASKS);
        #[cfg(target_os = "macos")]
        asked.args(["-e", SCRIPT]);
        // Never on the terminal the editor was started from.
        #[cfg(not(target_os = "macos"))]
        asked.arg("--disable-internal-agent");
        asked.arg(murci).arg(WRITE).arg(text).arg(path);
        run(asked, begun)
    }

    pub(super) fn run<T>(mut asked: Command, begun: impl FnOnce() -> T) -> io::Result<()> {
        let mut child = asked.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut line = String::new();
        if let Some(out) = child.stdout.take() {
            BufReader::new(out).read_line(&mut line)?;
        }
        let _task = (line.trim_end() == BEGUN).then(begun);
        let mut said = String::new();
        if let Some(mut err) = child.stderr.take() {
            err.read_to_string(&mut said)?;
        }
        let code = child.wait()?.code();
        match (code, line.is_empty()) {
            (Some(0), _) => Ok(()),
            // `pkexec`, when it was dismissed.
            (Some(126), true) => Err(refusal("")),
            // It ran, so the number is its own.
            (Some(code), false) => Err(io::Error::from_raw_os_error(code)),
            _ => Err(refusal(&said)),
        }
    }

    /// Why the program never ran, or, on a Mac, what it ended in: `osascript`
    /// says that number in brackets at the end, and -128 for Cancel.
    pub(super) fn refusal(said: &str) -> io::Error {
        let said = said.trim();
        let code = said.strip_suffix(')').and_then(|said| said.rsplit_once('(')).and_then(|(_, code)| code.parse::<i32>().ok());
        match code {
            Some(-128) => io::Error::other("no administrator allowed it"),
            Some(code) if code > 0 => io::Error::from_raw_os_error(code),
            _ => match said.lines().next() {
                None => io::Error::other("no administrator allowed it"),
                Some(first) => io::Error::other(first.trim().to_string()),
            },
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    #[test]
    fn it_writes_the_text_and_leaves_the_file_what_it_was() {
        let folder = crate::testing::temp_path("administrator");
        std::fs::create_dir_all(&folder).unwrap();
        let (text, path) = (folder.join("text"), folder.join("a 'quoted' name"));
        std::fs::write(&text, "new\n").unwrap();
        std::fs::write(&path, "old\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert_eq!(write_for(&text, &path), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o640);

        let new = folder.join("not/there/yet");
        assert_eq!(write_for(&text, &new), 0);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "new\n");

        assert_ne!(write_for(&folder.join("nothing"), &path), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n", "left as it was");
    }

    /// A file of ours that we may not write, in a folder we may not write in.
    #[test]
    #[ignore = "asks for an administrator's password; run with `make administrator`"]
    fn a_real_administrator_writes_what_we_may_not() {
        use std::os::unix::fs::MetadataExt as _;
        let murci = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/debug/murci");
        assert!(murci.exists(), "`make administrator` builds it first");
        let root = crate::testing::temp_path("denied");
        let folder = root.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        let (text, path) = (root.join("text"), folder.join("file"));
        std::fs::write(&text, "new\n").unwrap();
        std::fs::write(&path, "old\n").unwrap();
        let owner = path.metadata().unwrap().uid();
        let allow = |path: &Path, mode| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        allow(&path, 0o444);
        allow(&folder, 0o555);
        let refused = std::fs::write(&path, "ours\n").map_err(|why| why.kind());
        let mut is_begun = false;
        let written = write_by(&murci, &text, &path, || is_begun = true);
        let now = std::fs::read_to_string(&path).unwrap();
        let held = path.metadata().unwrap();
        // For the folder of the tests to be deleted.
        allow(&folder, 0o755);
        assert_eq!(refused, Err(io::ErrorKind::PermissionDenied));
        written.unwrap();
        assert_eq!(now, "new\n");
        assert_eq!((held.uid(), held.mode() & 0o777), (owner, 0o444), "still ours, and as it was");
        assert_eq!(is_begun, !cfg!(target_os = "macos"));
    }

    /// Run through a stand-in for the program that asks.
    fn asked(script: &str) -> (Result<(), String>, bool) {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let mut is_begun = false;
        let ended = run(command, || is_begun = true).map_err(|why| why.to_string());
        (ended, is_begun)
    }

    #[test]
    fn what_became_of_it_is_told_apart() {
        let denied = io::Error::from_raw_os_error(13).to_string();
        assert_eq!(asked("echo begun"), (Ok(()), true));
        assert_eq!(asked("echo begun; exit 13"), (Err(denied), true));
        // Dismissed, which `pkexec` says nothing about, and nobody to ask.
        assert_eq!(asked("exit 126"), (Err("no administrator allowed it".into()), false));
        assert_eq!(asked("echo 'Error: no agent' >&2; exit 127"), (Err("Error: no agent".into()), false));
    }

    #[test]
    fn a_mac_says_the_number_in_words() {
        assert_eq!(refusal("0:9: execution error: User canceled. (-128)\n").to_string(), "no administrator allowed it");
        assert_eq!(refusal("0:9: execution error: The command exited with a non-zero status. (30)").raw_os_error(), Some(30));
        assert_eq!(refusal("no brackets here").to_string(), "no brackets here");
    }
}
