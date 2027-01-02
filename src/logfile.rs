//! `murci.log` in the user folder: what the editor said and what went wrong,
//! of this run alone, what nobody is told too.
//!
//! It is followed as any file of the user folder is, so nothing that a write to
//! it causes may be written in it.
//!
//! Lines go to a thread that writes them, a few at a time. A panic is the one
//! thing written where it happens: nothing runs after it.

use std::fmt::Display;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

use crate::state::progress::spoken;

pub const NAME: &str = "murci.log";
/// How long it may be, and how much of its end is left once it is longer.
const ENOUGH: u64 = 4 * 1024 * 1024;
const LATEST: u64 = 1024 * 1024;
/// How long lines are gathered for: what is said comes in bursts, and each
/// write is news to whoever follows the folder.
const GATHER: Duration = Duration::from_millis(250);

/// Where lines go once this process is the editor. Until then, and in the
/// tests, what goes wrong is only printed.
static LINES: OnceLock<Sender<Message>> = OnceLock::new();
/// Whether what is printed ends in the file by itself.
static IS_PRINTED_ON: AtomicBool = AtomicBool::new(false);

enum Message {
    Line { at: jiff::Timestamp, took: Option<Duration>, said: String },
    Flush(Sender<()>),
}

pub fn path() -> Option<PathBuf> {
    Some(crate::user::dir()?.join(NAME))
}

/// The file, for a process to print on when nobody reads what it prints.
pub fn to_print_on() -> std::io::Result<std::fs::File> {
    opened(&path().ok_or(std::io::ErrorKind::NotFound)?)
}

fn opened(log: &Path) -> std::io::Result<std::fs::File> {
    // The first run of all has no user folder yet.
    if let Some(folder) = log.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(log)
}

/// Add to the file, which keeps only its latest lines once it is too long. In
/// place: what this process prints goes on ending in it.
fn write(log: &Path, text: &str) -> std::io::Result<()> {
    let mut file = opened(log)?;
    file.write_all(text.as_bytes())?;
    if file.metadata()?.len() <= ENOUGH {
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new().read(true).write(true).open(log)?;
    let mut latest = Vec::new();
    file.seek(SeekFrom::End(-(LATEST as i64)))?;
    file.read_to_end(&mut latest)?;
    // One line longer than all that is left is cut instead.
    let whole = latest[..latest.len() - 1].iter().position(|byte| *byte == b'\n').map_or(0, |end| end + 1);
    file.set_len(0)?;
    file.rewind()?;
    file.write_all(&latest[whole..])
}

/// Begin to write: this process is the editor. `is_alone` is whether no other one
/// is writing in it, whose lines are not this one's to take away.
pub fn open(is_alone: bool) {
    let Some(path) = path() else { return };
    let (tx, rx) = crossbeam_channel::unbounded();
    if LINES.set(tx).is_err() {
        return;
    }
    IS_PRINTED_ON.store(is_printed_on(&path), Ordering::Relaxed);
    let to = path.clone();
    crate::workers::start("log", move || keep(&rx, &to, is_alone));
    hear_libraries();
    on_panic(path);
    note(format!("Murci {} starts on {} {}, process {}", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH, std::process::id()));
    // On the disk now: a graphics driver may end the process before the next line.
    if let Some(lines) = LINES.get() {
        // Nobody waits for the answer, and nobody writes only once it is over.
        let _ = lines.send(Message::Flush(crossbeam_channel::bounded(1).0));
    }
}

/// Whether the error output of this process is this file.
#[cfg(unix)]
fn is_printed_on(log: &Path) -> bool {
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    let printed = std::io::stderr().as_fd().try_clone_to_owned().and_then(|held| std::fs::File::from(held).metadata());
    printed.ok().zip(std::fs::metadata(log).ok()).is_some_and(|(printed, log)| (printed.dev(), printed.ino()) == (log.dev(), log.ino()))
}

/// A program with windows has no error output there but the one it was given,
/// which [`prints_here`] is told of.
#[cfg(windows)]
fn is_printed_on(_log: &Path) -> bool {
    IS_PRINTED_ON.load(Ordering::Relaxed)
}

/// What this process prints goes to the file from here on.
#[cfg(windows)]
pub fn prints_here() {
    IS_PRINTED_ON.store(true, Ordering::Relaxed);
}

/// Write down what nobody is told, and nobody has to do anything about.
pub fn note(said: impl Display) {
    send(None, said.to_string());
}

/// Write down what the editor said, or a task that ended and what it `took`.
pub fn said(said: &str, took: Option<Duration>) {
    send(took, said.to_string());
}

/// Write down what went wrong, and print it for who may be at a terminal.
pub fn complain(why: std::fmt::Arguments) {
    if !IS_PRINTED_ON.load(Ordering::Relaxed) {
        eprintln!("{why}");
    }
    note(why);
}

/// As `eprintln!`, into the log as well.
macro_rules! complain {
    ($($said:tt)*) => { $crate::logfile::complain(format_args!($($said)*)) };
}

fn send(took: Option<Duration>, said: String) {
    if let Some(lines) = LINES.get() {
        // Nobody writes any more: the process is ending.
        let _ = lines.send(Message::Line { at: jiff::Timestamp::now(), took, said });
    }
}

/// Wait for what was said to be in the file, though not for a disk that does
/// not answer.
pub fn flush() {
    let (done, is_done) = crossbeam_channel::bounded(1);
    if LINES.get().is_some_and(|lines| lines.send(Message::Flush(done)).is_ok()) {
        let _ = is_done.recv_timeout(Duration::from_secs(1));
    }
}

fn keep(rx: &Receiver<Message>, log: &Path, is_alone: bool) {
    // What the runs before this one said is not kept.
    if is_alone && let Err(why) = opened(log).and_then(|_| std::fs::File::create(log)) {
        eprintln!("{}: {why}", log.display());
    }
    let zone = jiff::tz::TimeZone::system();
    let mut lines = Lines::default();
    while let Ok(first) = rx.recv() {
        let mut text = String::new();
        let mut asking = Vec::new();
        let until = std::time::Instant::now() + GATHER;
        let mut next = Some(first);
        while let Some(message) = next {
            match message {
                Message::Line { at, took, said } => lines.add(&mut text, &zone, at, took, &said),
                Message::Flush(done) => {
                    lines.end(&mut text);
                    asking.push(done);
                }
            }
            next = match asking.is_empty() {
                true => rx.recv_deadline(until).ok(),
                false => rx.try_recv().ok(),
            };
        }
        // Nowhere to write is nowhere to say so but there.
        if let Err(why) = write(log, &text) {
            eprintln!("{}: {why}", log.display());
        }
        for done in asking {
            // It may have stopped waiting.
            let _ = done.send(());
        }
    }
}

/// The lines as they are written: in the columns of the Log tab, with the day,
/// and one that only repeats the last counted instead.
#[derive(Default)]
struct Lines {
    last: String,
    repeats: usize,
}

impl Lines {
    fn add(&mut self, text: &mut String, zone: &jiff::tz::TimeZone, at: jiff::Timestamp, took: Option<Duration>, said: &str) {
        let said = said.trim();
        if said.is_empty() {
            return;
        }
        if said == self.last {
            self.repeats += 1;
            return;
        }
        self.end(text);
        self.last = said.to_string();
        let at = zone.to_datetime(at).strftime("%Y-%m-%d %H:%M:%S%.3f");
        // What goes on for lines stays under its own words.
        let under = format!("\n{:width$}", "", width = DATED + crate::state::log::TOOK + 2);
        *text += &format!("{at}  {}  {}\n", crate::state::log::column(took), said.replace('\n', &under));
    }

    /// Say how often the last was repeated, if it was.
    fn end(&mut self, text: &mut String) {
        if self.repeats > 0 {
            *text += &format!("{:width$}the last line, {} more times\n", "", self.repeats, width = DATED + crate::state::log::TOOK + 2);
            self.repeats = 0;
        }
    }
}

/// How wide the day and the time are, with the space after them.
const DATED: usize = "2000-01-01 00:00:00.000  ".len();

/// Have what goes wrong in the libraries told here: windows, drawing, files.
pub fn hear_libraries() {
    // Refused once it is set, which is all this wants.
    if log::set_logger(&Libraries).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
}

struct Libraries;

impl log::Log for Libraries {
    fn enabled(&self, about: &log::Metadata) -> bool {
        about.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            #[cfg(target_os = "linux")]
            crate::workers::os::dialogs::heard(record);
            note(format!("{} in {}: {}", record.level().as_str().to_lowercase(), record.target(), record.args()));
        }
    }

    fn flush(&self) {}
}

/// Have a panic written down before it ends the editor.
fn on_panic(log: PathBuf) {
    let printed = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        // What led to it goes first, unless it is the writing that panicked.
        flush();
        let at = jiff::tz::TimeZone::system().to_datetime(jiff::Timestamp::now()).strftime("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        let text = format!("{at}  Murci ends, in its thread {thread}: {panic}\n{}\n", std::backtrace::Backtrace::force_capture());
        if let Err(why) = write(&log, &text) {
            eprintln!("{}: {why}", log.display());
        }
        if !IS_PRINTED_ON.load(Ordering::Relaxed) {
            printed(panic);
        }
    }));
}

/// Says so when what it stands for was slow: a frame that takes this long is
/// the whole editor standing still.
pub struct Frame(std::time::Instant);

impl Frame {
    const SLOW: Duration = Duration::from_millis(100);

    pub fn begin() -> Frame {
        Frame(std::time::Instant::now())
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        let took = self.0.elapsed();
        if took >= Frame::SLOW {
            note(format!("a slow frame: {}", spoken(took)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In columns, a repeat counted, and what goes on for lines under its words.
    #[test]
    fn lines_are_dated_and_repeats_counted() {
        let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(2));
        let at = jiff::Timestamp::from_millisecond(5).expect("a time");
        let mut lines = Lines::default();
        let mut text = String::new();
        for (said, took) in [("saved", None), ("saved", None), ("saved", None), ("Pull: done", Some(Duration::from_secs(30))), ("one\ntwo", None), (" ", None)] {
            lines.add(&mut text, &zone, at, took, said);
        }
        let blank = " ".repeat(DATED + crate::state::log::TOOK + 2);
        let day = "1970-01-01 02:00:00.005  ";
        assert_eq!(text, format!("{day}             saved\n{blank}the last line, 2 more times\n{day}       30 s  Pull: done\n{day}             one\n{blank}two\n"));
    }

    /// A run begins it empty, and one that says too much leaves its latest lines
    /// in it, whole, and no other file.
    #[test]
    fn a_log_is_of_one_run_and_keeps_its_latest_lines() {
        let folder = crate::testing::temp_path("logfile").join("user");
        let log = folder.join(NAME);
        for _ in 0..2 {
            let (tx, rx) = crossbeam_channel::unbounded();
            let to = log.clone();
            let writer = std::thread::spawn(move || keep(&rx, &to, true));
            for n in 0..2 {
                let (done, is_done) = crossbeam_channel::bounded(1);
                tx.send(Message::Line { at: jiff::Timestamp::now(), took: None, said: format!("line {n}") }).expect("it listens");
                tx.send(Message::Flush(done)).expect("it listens");
                is_done.recv_timeout(Duration::from_secs(10)).expect("it is written");
                assert_eq!(std::fs::read_to_string(&log).expect("a log").lines().count(), n + 1);
            }
            drop(tx);
            writer.join().expect("it ends");
        }
        let line = format!("{}\n", "é".repeat(50));
        write(&log, &line.repeat(ENOUGH as usize / line.len() + 1)).expect("made long");
        write(&log, "the last\n").expect("written");
        let left = std::fs::read_to_string(&log).expect("whole characters");
        assert!(left.len() as u64 <= LATEST + line.len() as u64 && left.len() as u64 > LATEST / 2, "{}", left.len());
        assert!(left.starts_with(&line) && left.ends_with(&format!("{line}the last\n")));
        write(&log, &format!("{}\n", "x".repeat(ENOUGH as usize))).expect("one long line");
        assert_eq!(std::fs::metadata(&log).expect("there").len(), LATEST);
        assert_eq!(std::fs::read_dir(&folder).expect("a folder").count(), 1);
    }
}
