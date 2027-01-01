//! What the editor has said: every status line, error and task that ended, and the
//! tab showing them when one is open.

use std::collections::VecDeque;
use std::time::Duration;

use super::document::DocId;
use super::progress::spoken;

/// How many lines are kept. Older ones go: this is a record of the session's
/// recent past, not an archive.
pub const KEPT: usize = 2000;

/// How wide the column of what a task took is: the longest there can be.
pub const TOOK: usize = "59 min 59 s".len();

/// What a task took, in its column; nothing in it for what is no task's end.
pub fn column(took: Option<Duration>) -> String {
    format!("{:>TOOK$}", took.map(spoken).unwrap_or_default())
}

pub struct Log {
    /// Where the clock on the wall is, read once: asking again reads the disk.
    zone: jiff::tz::TimeZone,
    lines: VecDeque<String>,
    /// The last thing said, to drop a repeat of it.
    last: String,
    /// The document showing the log, while one is.
    pub doc: Option<DocId>,
}

impl Default for Log {
    fn default() -> Self {
        Log { zone: jiff::tz::TimeZone::system(), lines: VecDeque::new(), last: String::new(), doc: None }
    }
}

impl Log {
    /// Record `said` at `now`, in columns: the time of day, what it `took` where
    /// it is a task's end, and the words.
    /// The line as written, or `None` for nothing or a repeat; a task that ends
    /// again took another time, and is no repeat.
    pub fn push(&mut self, said: &str, took: Option<Duration>, now: jiff::Timestamp) -> Option<String> {
        if said.trim().is_empty() || took.is_none() && said == self.last {
            return None;
        }
        self.last = said.to_string();
        let at = self.zone.to_datetime(now).strftime("%H:%M:%S");
        let line = format!("{at}  {}  {}", column(took), said.replace('\n', " "));
        if self.lines.len() == KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(line.clone());
        Some(line)
    }

    /// Every line kept, the newest first, each ending in a newline.
    pub fn text(&self) -> String {
        self.lines.iter().rev().map(|line| format!("{line}\n")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A task is written down when it is over, with how it ended.
    #[test]
    fn a_task_that_ends_is_in_the_log() {
        use crate::state::action::Action;
        use crate::state::progress::{Ended, Work};
        let (w, _rx) = crate::workers::Workers::new();
        let mut state = crate::state::AppState::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        state.apply(Action::ShowLog, &w);
        Work::new("Copying").start(&tx).finish(Ended::Done);
        Work::new("Pull").start(&tx).finish(Ended::Failed("no such host".into()));
        for action in rx.try_iter() {
            state.apply(action, &w);
        }
        let shown = state.docs[state.log.doc.unwrap()].text.to_string();
        for line in ["Copying: done", "Pull: failed: no such host"] {
            let written = shown.lines().find(|written| written.ends_with(line)).unwrap_or_else(|| panic!("{line:?} in {shown:?}"));
            assert!(written.trim_end_matches(line).ends_with(" ms  "), "{written:?} says what it took");
        }
    }

    #[test]
    fn a_repeat_or_nothing_is_not_written_and_old_lines_go() {
        let mut log = Log::default();
        let now = jiff::Timestamp::UNIX_EPOCH;
        log.zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(2));
        assert_eq!(log.push("saved", None, now).as_deref(), Some("02:00:00               saved"));
        assert!(log.push("saved", None, now).is_none());
        assert!(log.push("", None, now).is_none());
        assert!(log.push("two\nlines", None, now).unwrap().ends_with("two lines"));
        // What took longest lines up with what took least, and each is written.
        let ends = [350, 350, 3_599_000, 86_399_000].map(|millis| log.push("Format: done", Some(Duration::from_millis(millis)), now).unwrap());
        assert_eq!(ends[0], "02:00:00       350 ms  Format: done");
        assert!(ends.iter().all(|line| line.find("Format") == ends[0].find("Format")), "{ends:?}");
        for n in 0..KEPT {
            log.push(&n.to_string(), None, now);
        }
        assert_eq!(log.text().lines().count(), KEPT);
        assert!(!log.text().contains("saved"));
    }
}
