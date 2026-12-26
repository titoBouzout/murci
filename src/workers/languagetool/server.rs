//! The LanguageTool that Murci installs, run for as long as Murci is.
//!
//! Started by the first text there is to check rather than with the editor, so
//! that whoever only writes code never pays for its memory. Then it stays: what
//! it knows of a language takes seconds to read.

use std::io::{BufRead, BufReader, Read};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::state::progress::Work;
use crate::workers::program::{self, Running};

/// Where Java and LanguageTool are, below the folder of the install.
pub const JAVA: &str = "java";
pub const TOOL: &str = "app";

const JAVA_PROGRAM: &str = if cfg!(target_os = "macos") {
    "Contents/Home/bin/java"
} else if cfg!(windows) {
    "bin/java.exe"
} else {
    "bin/java"
};

/// The most Java keeps for LanguageTool. With half of this, reading a third
/// language took ten seconds and a fourth ended it.
const HEAP: &str = "-Xmx1g";

/// How long it has to start, and to answer: the first text in a language waits
/// for all that is known of it to be read.
const PATIENCE: Duration = Duration::from_secs(60);

/// How many times in a row it may end by itself before it is left alone.
const TRIES: u32 = 3;

/// The folder of the install, below that of the language servers.
pub fn folder() -> Option<PathBuf> {
    crate::user::servers_dir().map(|root| root.join("languagetool"))
}

pub struct Local {
    folder: Option<PathBuf>,
    running: Option<Server>,
    /// How many have ended by themselves since one last answered.
    lost: u32,
}

impl Local {
    pub fn at(folder: Option<PathBuf>) -> Local {
        Local { folder, running: None, lost: 0 }
    }

    fn java(&self) -> Option<PathBuf> {
        self.folder.as_ref().map(|folder| folder.join(JAVA).join(JAVA_PROGRAM)).filter(|java| java.is_file())
    }

    pub fn is_installed(&self) -> bool {
        self.java().is_some()
    }

    /// Ask it something, given its address and how long to wait. It is started
    /// if it does not run, and again if it ended of what it was asked.
    pub fn ask<T>(&mut self, actions: &Sender<Action>, ask: impl Fn(&str, Duration) -> Result<T, String>) -> Result<T, String> {
        loop {
            if self.lost >= TRIES {
                return Err("LanguageTool keeps stopping; turn Language Tool off and on to try again".into());
            }
            let server = match &mut self.running {
                Some(server) => server,
                None => match self.start(actions) {
                    Ok(server) => self.running.insert(server),
                    Err(why) => {
                        self.lost += 1;
                        return Err(why);
                    }
                },
            };
            match ask(&server.address(), PATIENCE) {
                Err(why) if !server.has_ended() => return Err(why),
                Err(_) => {
                    self.running = None;
                    self.lost += 1;
                }
                answer => {
                    self.lost = 0;
                    return answer;
                }
            }
        }
    }

    fn start(&self, actions: &Sender<Action>) -> Result<Server, String> {
        let (Some(folder), Some(java)) = (&self.folder, self.java()) else {
            return Err("LanguageTool is not installed".into());
        };
        let mut task = Work::new("Starting LanguageTool").passing().start(actions);
        Server::start(&java, &folder.join(TOOL)).inspect_err(|why| task.failed(why.clone()))
    }

    /// End it, and forgive it what it did. The next text starts it again.
    pub fn stop(&mut self) {
        self.running = None;
        self.lost = 0;
    }

    #[cfg(test)]
    pub fn kill_for_a_test(&mut self) {
        self.running.as_mut().unwrap().child.kill_all();
    }

    /// Delete the install. Out of the way first, so that what cannot be
    /// deleted is not taken for one.
    pub fn uninstall(&mut self) -> Result<(), String> {
        self.stop();
        let folder = self.folder.as_ref().filter(|folder| folder.exists()).ok_or("LanguageTool is not installed")?;
        let said = |err: std::io::Error| format!("{}: {err}", folder.display());
        let old = folder.with_extension("old");
        if old.exists() {
            crate::workers::delete::dir_all(&old).map_err(said)?;
        }
        crate::disk::patiently(|| std::fs::rename(folder, &old)).map_err(said)?;
        crate::disk::patiently(|| crate::workers::delete::dir_all(&old)).map_err(said)
    }
}

struct Server {
    child: Running,
    port: u16,
}

impl Server {
    fn start(java: &Path, tool: &Path) -> Result<Server, String> {
        let port = free_port().map_err(|err| err.to_string())?;
        let mut command = ending_with_us(java);
        command
            // Without the file in the temporary folder by which Java's own
            // tools find it.
            .args([HEAP, "-XX:+UseSerialGC", "-XX:+ExitOnOutOfMemoryError", "-XX:-UsePerfData"])
            .args(["-cp", "languagetool-server.jar", "org.languagetool.server.HTTPServer", "--port", &port.to_string()])
            .current_dir(tool)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = Running::start_owned(&mut command).map_err(|err| format!("{}: {err}", java.display()))?;
        let errors = child.stderr.take();
        let mut server = Server { child, port };
        // Read to its end whatever it says: a full pipe would stop it.
        let said = std::thread::spawn(move || errors.map(last_said).unwrap_or_default());
        let since = Instant::now();
        while TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err() {
            if server.has_ended() {
                let said = said.join().unwrap_or_default();
                return Err(format!("LanguageTool did not start: {said}"));
            }
            if since.elapsed() > PATIENCE {
                return Err("LanguageTool takes too long to start".into());
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        Ok(server)
    }

    fn address(&self) -> String {
        format!("http://{}:{}", Ipv4Addr::LOCALHOST, self.port)
    }

    fn has_ended(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.child.kill_all();
        if let Err(why) = self.child.wait() {
            eprintln!("LanguageTool: {why}");
        }
    }
}

/// One nobody listens on now. LanguageTool cannot be asked to pick its own.
fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?.port())
}

/// A program that ends when we do, however we do, given a pipe for its input:
/// the pipe closes with us, and what waits on it ends the program. On Windows
/// [`Running::start_owned`] is all it takes.
fn ending_with_us(program: &Path) -> Command {
    if cfg!(windows) {
        return program::quiet(program);
    }
    const SCRIPT: &str = r#"exec 3<&0 </dev/null
{ read -r _ <&3; kill -KILL $$; } >/dev/null 2>&1 &
exec 3<&-
exec "$@""#;
    let mut command = program::quiet("sh");
    command.args(["-c", SCRIPT, "sh"]).arg(program);
    command
}

/// Whether Java starts from this folder. On Windows it knows its own place only
/// in the letters of the system's code page, short names or not.
#[cfg(windows)]
pub fn java_runs_from(folder: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{CP_ACP, CP_UTF8, GetACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
    // SAFETY: it takes nothing.
    if folder.as_os_str().is_ascii() || unsafe { GetACP() } == CP_UTF8 {
        return true;
    }
    let name: Vec<u16> = folder.as_os_str().encode_wide().collect();
    let mut lost = 0;
    // SAFETY: `name` is as long as is said, and with no room given nothing is written but `lost`.
    let len = unsafe {
        WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS, name.as_ptr(), name.len() as i32, std::ptr::null_mut(), 0, std::ptr::null(), &mut lost)
    };
    len > 0 && lost == 0
}

#[cfg(not(windows))]
pub fn java_runs_from(_: &Path) -> bool {
    true
}

/// The last thing said that is not a line of a stack trace.
fn last_said(errors: impl Read) -> String {
    let lines = BufReader::new(errors).split(b'\n').map_while(Result::ok);
    let said = lines.filter(|line| line.first().is_some_and(|first| !first.is_ascii_whitespace())).last();
    String::from_utf8_lossy(&said.unwrap_or_default()).trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_installed_is_not_started() {
        let (actions, heard) = crossbeam_channel::unbounded();
        let mut local = Local::at(Some(crate::testing::temp_path("no-languagetool")));
        assert!(!local.is_installed());
        assert!(local.ask(&actions, |_, _| Ok(())).unwrap_err().contains("not installed"));
        assert!(local.uninstall().unwrap_err().contains("not installed"));
        assert!(heard.is_empty());
    }

    /// Whatever ends the editor closes the pipe, a crash included.
    #[cfg(unix)]
    #[test]
    fn it_ends_when_the_pipe_to_us_closes() {
        let mut child = ending_with_us(Path::new("sleep")).arg("60").stdin(Stdio::piped()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none(), "it runs while we do");
        drop(child.stdin.take());
        let since = Instant::now();
        assert!(!child.wait().unwrap().success());
        assert!(since.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn why_it_did_not_start_is_said_in_a_line() {
        let trace = "WARNING: x\nException in thread \"main\" java.lang.Error: no\n\tat a.b(C.java)\n\n";
        assert_eq!(last_said(trace.as_bytes()), "Exception in thread \"main\" java.lang.Error: no");
        assert_eq!(last_said("".as_bytes()), "");
    }
}
