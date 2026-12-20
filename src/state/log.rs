//! What the editor has said: every status line and error, newest last, and the
//! tab showing them when one is open.

use std::collections::VecDeque;
use std::time::Instant;

use super::document::DocId;

/// How many lines are kept. Older ones go: this is a record of the session's
/// recent past, not an archive.
pub const KEPT: usize = 2000;

pub struct Log {
    started: Instant,
    lines: VecDeque<String>,
    /// The last thing said, to drop a repeat of it.
    last: String,
    /// The document showing the log, while one is.
    pub doc: Option<DocId>,
}

impl Default for Log {
    fn default() -> Self {
        Log { started: Instant::now(), lines: VecDeque::new(), last: String::new(), doc: None }
    }
}

impl Log {
    /// Record `said` at `now`, stamped with the time since the log began.
    /// The line as written, or `None` for nothing or a repeat.
    pub fn push(&mut self, said: &str, now: Instant) -> Option<String> {
        if said.trim().is_empty() || said == self.last {
            return None;
        }
        self.last = said.to_string();
        let at = now.saturating_duration_since(self.started).as_secs_f64();
        let line = format!("{at:>9.3}  {}", said.replace('\n', " "));
        if self.lines.len() == KEPT {
            self.lines.pop_front();
        }
        self.lines.push_back(line.clone());
        Some(line)
    }

    /// Every line kept, one per line, ending in a newline.
    pub fn text(&self) -> String {
        self.lines.iter().map(|line| format!("{line}\n")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeat_or_nothing_is_not_written_and_old_lines_go() {
        let mut log = Log::default();
        let now = log.started;
        assert!(log.push("saved", now).is_some());
        assert!(log.push("saved", now).is_none());
        assert!(log.push("", now).is_none());
        assert!(log.push("two\nlines", now).unwrap().ends_with("two lines"));
        for n in 0..KEPT {
            log.push(&n.to_string(), now);
        }
        assert_eq!(log.text().lines().count(), KEPT);
        assert!(!log.text().contains("saved"));
    }
}
