//! What is taking time, and how far along it is.
//!
//! Most of what the editor asks a worker for answers in the time it takes to
//! paint a frame, and the answer *is* the report: a listing appears, a tab
//! opens, a line goes green. A handful of things do not — pasting a folder of
//! ten thousand files, emptying a selection into the trash — and until there
//! was somewhere to say so, the only sign the editor was working was that
//! nothing had happened yet.
//!
//! So a job that can outlive a frame opens a [`Task`] here, says how far along
//! it is while it runs, and closes it. The status line grows one button that
//! reflects all of them at once, and the button opens the list.
//!
//! Three things this is written around:
//!
//! - **Cost is the tasks, and there are as many of them as the user started.**
//!   Nothing here walks documents, files or matches: a task is a name, two
//!   numbers and a line of detail, and the button reads a sum over a handful of
//!   them once a frame.
//! - **A worker reports through a [`Reporter`], which throttles.** A copy of a
//!   thousand small files would otherwise be a thousand actions in a frame, all
//!   but the last of them drawn by nobody. Updates go at most every
//!   [`Reporter::INTERVAL`], and the last one always goes.
//! - **A task that ends without saying so cannot happen.** `Reporter` finishes
//!   itself when it is dropped, so an early return, an `?` or a panic on the
//!   worker thread still closes the row rather than leaving a bar at 40%
//!   forever.
//!
//! Ids are handed out by [`next_id`] rather than by `AppState`, because the
//! worker needs one before its first message can reach the state — and it is a
//! counter, so the id a reply carries can only ever mean the task that opened
//! it.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::state::action::Action;

/// The next task id. Never reused: an id is only ever compared with the one a
/// task was opened under, and a wrapped counter would let a late reply from a
/// finished job land on a running one.
static NEXT: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// How long a finished task stays on the list.
///
/// Long enough that a copy which took two seconds is still readable when the
/// pointer arrives, short enough that the button goes away on its own. A task
/// that *failed* is not kept longer: the failure is an `Action::Error` as
/// well, and the status line is where an error is read.
pub const LINGER: Duration = Duration::from_secs(4);

/// What a job has to say about itself.
pub enum Step {
    /// It has begun. `total` is the size of the work in whatever unit it
    /// counts — bytes, files, items — and 0 means it does not know, which is
    /// an honest answer and draws as a bar with no end rather than as one that
    /// is finished.
    Started { what: String, total: u64 },
    /// How far it has got, and what it is on right now.
    Advanced { done: u64, total: u64, detail: String },
    /// It is over, well or badly.
    Finished { error: Option<String> },
}

/// One thing that is taking time.
pub struct Task {
    pub id: u64,
    /// What it is, in the words the row is read with: "Copying src".
    pub what: String,
    /// What it is on at this moment — usually a file name. Empty until it says.
    pub detail: String,
    pub done: u64,
    /// The size of the work, in the same unit as `done`; 0 while unknown.
    pub total: u64,
    /// When it ended, and `None` while it is running.
    pub finished: Option<Instant>,
    pub error: Option<String>,
}

impl Task {
    /// How far along, between 0 and 1 — `None` when the job never said how big
    /// the work was, which is the case a bar cannot honestly draw.
    pub fn fraction(&self) -> Option<f32> {
        if self.finished.is_some() {
            return Some(1.0);
        }
        match self.total {
            0 => None,
            total => Some((self.done as f32 / total as f32).clamp(0.0, 1.0)),
        }
    }

    pub fn running(&self) -> bool {
        self.finished.is_none()
    }
}

/// Everything taking time, in the order it was started.
///
/// One list for the program rather than one per window: a paste is a paste
/// whichever window asked for it, and a second window is a second place to be
/// working, not a second copy of what the machine is doing.
#[derive(Default)]
pub struct Tasks {
    list: Vec<Task>,
}

impl Tasks {
    pub fn tasks(&self) -> &[Task] {
        &self.list
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// How many are still going.
    pub fn running(&self) -> usize {
        self.list.iter().filter(|task| task.running()).count()
    }

    /// The button's answer: how far along everything running is, taken
    /// together — `None` while nothing is running, or while none of what is
    /// running knows its size.
    ///
    /// The sum of the parts rather than the mean of the fractions: a job of ten
    /// files and a job of ten thousand are not half the work each, and a bar
    /// that jumped to 50% because the small one finished would be saying so.
    /// Jobs that do not know their size are left out of both sums — they are
    /// what the animation is for.
    pub fn fraction(&self) -> Option<f32> {
        let (mut done, mut total) = (0u64, 0u64);
        for task in self.list.iter().filter(|task| task.running() && task.total > 0) {
            done += task.done.min(task.total);
            total += task.total;
        }
        match total {
            0 => None,
            total => Some((done as f32 / total as f32).clamp(0.0, 1.0)),
        }
    }

    /// A job saying something. An id nothing answers to is dropped, which is
    /// what a step arriving after its task was swept looks like.
    pub fn apply(&mut self, id: u64, step: Step) {
        match step {
            Step::Started { what, total } => self.list.push(Task {
                id,
                what,
                detail: String::new(),
                done: 0,
                total,
                finished: None,
                error: None,
            }),
            Step::Advanced { done, total, detail } => {
                if let Some(task) = self.list.iter_mut().find(|task| task.id == id) {
                    task.done = done;
                    // The size can move: a walk that finds more as it goes is
                    // more honest about it than one that keeps a total it
                    // knows is wrong.
                    task.total = total;
                    task.detail = detail;
                }
            }
            Step::Finished { error } => {
                if let Some(task) = self.list.iter_mut().find(|task| task.id == id) {
                    task.finished = Some(Instant::now());
                    task.detail = String::new();
                    task.error = error;
                }
            }
        }
    }

    /// Drop the finished ones the linger has run out for. `true` when
    /// something went, which is what says the frame changed anything.
    pub fn sweep(&mut self, now: Instant) -> bool {
        let before = self.list.len();
        self.list
            .retain(|task| task.finished.is_none_or(|at| now.duration_since(at) < LINGER));
        self.list.len() != before
    }

    /// Whether anything on the list is past its linger and waiting to be
    /// swept. Asked by the button, which is what sends the sweep — nothing
    /// else is watching a clock on the editor's behalf.
    pub fn expired(&self, now: Instant) -> bool {
        self.list
            .iter()
            .any(|task| task.finished.is_some_and(|at| now.duration_since(at) >= LINGER))
    }
}

/// A worker's end of a task: opened when the work starts, closed when it ends,
/// and closed by `Drop` if the work ended some way that forgot to.
///
/// It holds a `Sender<Action>` and nothing else of the editor's — a worker
/// still cannot touch `AppState`, and every word of this arrives there as an
/// `Action` like any other reply.
pub struct Reporter {
    id: u64,
    actions: Sender<Action>,
    /// What it is, while it has not been announced yet. See [`Reporter::after`]:
    /// `None` once the row is on the list, which is also what says a `Finished`
    /// has to be sent when this is dropped.
    pending: Option<String>,
    /// When the work started, which is what `pending` is measured against.
    since: Instant,
    /// When the last update went, so the next one can be skipped.
    last: Instant,
    done: u64,
    total: u64,
    finished: bool,
}

impl Reporter {
    /// The most often a running job is allowed to say anything. Around three
    /// frames: fast enough that a bar moves smoothly, slow enough that a copy
    /// of ten thousand tiny files is a few hundred actions rather than ten
    /// thousand.
    pub const INTERVAL: Duration = Duration::from_millis(50);

    /// How long work has to have been going before it is worth saying so.
    ///
    /// Most copies and most deletions are over inside a frame or two, and a
    /// row that appears and lingers for every one of them is a status line
    /// flickering at every paste of a single file. So a `Reporter` built with
    /// [`Reporter::after`] says nothing at all until the work has outlived
    /// this — and a job that finishes first was never on the list.
    pub const DELAY: Duration = Duration::from_millis(200);

    /// Open a task the user will only be told about if it turns out to be
    /// slow: the row appears at the first [`Reporter::advance`] past
    /// [`Reporter::DELAY`], and never if the work ends before one.
    ///
    /// There is deliberately no way to open one that announces itself
    /// immediately. Everything that reports here is work whose length is
    /// unknown until it has been going a while — a paste of one small file and
    /// a paste of a folder of ten thousand are the same request — so "say so
    /// once it turns out to be slow" is the only rule that is right for both,
    /// and a second constructor would be an invitation to guess.
    pub fn after(actions: &Sender<Action>, what: impl Into<String>, total: u64) -> Reporter {
        let now = Instant::now();
        Reporter {
            id: next_id(),
            actions: actions.clone(),
            pending: Some(what.into()),
            since: now,
            last: now,
            done: 0,
            total,
            finished: false,
        }
    }

    /// Put the row on the list.
    fn announce(&mut self) {
        if let Some(what) = self.pending.take() {
            let _ = self.actions.send(Action::Task {
                id: self.id,
                step: Step::Started { what, total: self.total },
            });
        }
    }

    /// Another `by` units of the work are done, and this is what it is on.
    ///
    /// `detail` is a closure because it is usually a `format!` of a path, and
    /// nearly every call is thrown away by the throttle: a job that formats a
    /// name per file pays for the ones that are actually drawn only.
    pub fn advance(&mut self, by: u64, detail: impl FnOnce() -> String) {
        self.done += by;
        if self.pending.is_some() {
            if self.since.elapsed() < Reporter::DELAY {
                return;
            }
            self.announce();
        } else if self.last.elapsed() < Reporter::INTERVAL {
            return;
        }
        self.last = Instant::now();
        let _ = self.actions.send(Action::Task {
            id: self.id,
            step: Step::Advanced {
                done: self.done,
                total: self.total,
                detail: detail(),
            },
        });
    }

    /// The work turned out to be a different size than the walk said.
    pub fn resize(&mut self, total: u64) {
        self.total = total;
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// It is over. `Drop` does this too, so the only reason to call it is to
    /// say what went wrong.
    pub fn finish(mut self, error: Option<String>) {
        self.close(error);
    }

    fn close(&mut self, error: Option<String>) {
        // A job nobody was ever told about has nothing to close: it was quick,
        // which is the whole reason it was never announced.
        if self.finished || self.pending.is_some() {
            self.finished = true;
            return;
        }
        self.finished = true;
        let _ = self.actions.send(Action::Task {
            id: self.id,
            step: Step::Finished { error },
        });
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        self.close(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The button's number is the work, not the average of the jobs: a job of
    /// ten and a job of a thousand are not half each.
    #[test]
    fn the_aggregate_is_the_sum_of_the_work() {
        let mut tasks = Tasks::default();
        tasks.apply(1, Step::Started { what: "small".into(), total: 10 });
        tasks.apply(2, Step::Started { what: "big".into(), total: 1000 });
        tasks.apply(1, Step::Advanced { done: 10, total: 10, detail: String::new() });
        let fraction = tasks.fraction().expect("both know their size");
        assert!(fraction < 0.02, "the small one finishing barely moved it: {fraction}");
        assert_eq!(tasks.running(), 2);
    }

    /// A job that does not know how big it is contributes nothing to the bar
    /// rather than an invented denominator.
    #[test]
    fn a_job_of_unknown_size_is_left_out() {
        let mut tasks = Tasks::default();
        tasks.apply(1, Step::Started { what: "walking".into(), total: 0 });
        assert_eq!(tasks.fraction(), None);
        tasks.apply(2, Step::Started { what: "copying".into(), total: 4 });
        tasks.apply(2, Step::Advanced { done: 2, total: 4, detail: String::new() });
        assert_eq!(tasks.fraction(), Some(0.5));
    }

    /// A finished task is readable for a while and then goes on its own.
    #[test]
    fn a_finished_task_lingers_and_then_goes() {
        let mut tasks = Tasks::default();
        tasks.apply(1, Step::Started { what: "copying".into(), total: 1 });
        tasks.apply(1, Step::Finished { error: None });
        let now = Instant::now();
        assert!(!tasks.expired(now), "it is still readable");
        assert!(!tasks.sweep(now));
        assert_eq!(tasks.tasks().len(), 1);
        assert_eq!(tasks.running(), 0);
        assert_eq!(tasks.tasks()[0].fraction(), Some(1.0), "a finished bar is full");

        let later = now + LINGER + Duration::from_millis(1);
        assert!(tasks.expired(later));
        assert!(tasks.sweep(later));
        assert!(tasks.is_empty());
    }

    /// Work that is over before anyone could have read about it never reaches
    /// the list at all.
    #[test]
    fn a_quick_job_is_never_announced() {
        let (tx, rx) = crossbeam_channel::unbounded();
        {
            let mut reporter = Reporter::after(&tx, "Copying one.rs", 1);
            reporter.advance(1, || "one.rs".into());
        }
        assert!(rx.try_recv().is_err(), "nothing was said about it");
    }

    /// A worker thread that ends without saying so — an early return, a `?` —
    /// still closes its row.
    ///
    /// It waits out `Reporter::DELAY` on purpose: a task that was never
    /// announced has nothing to leave behind, so the only way to test the
    /// promise is with a job slow enough to have been announced.
    #[test]
    fn a_dropped_reporter_finishes_its_task() {
        let (tx, rx) = crossbeam_channel::unbounded();
        {
            let mut reporter = Reporter::after(&tx, "Copying src", 2);
            std::thread::sleep(Reporter::DELAY);
            reporter.advance(1, || "one".into());
        }
        let mut tasks = Tasks::default();
        let mut id = 0;
        while let Ok(Action::Task { id: at, step }) = rx.try_recv() {
            id = at;
            tasks.apply(at, step);
        }
        assert_eq!(tasks.tasks().len(), 1, "one task, opened and closed");
        assert_eq!(tasks.tasks()[0].id, id);
        assert_eq!(tasks.running(), 0, "the drop closed it");
    }
}
