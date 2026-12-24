//! What is taking time, how far along it is, and how to stop it.
//!
//! Whatever can outlive [`DELAY`] is listed here, no matter which part of the
//! editor is doing it: whoever does the work describes it as [`Work`] and holds
//! the [`Reporter`] that starting it gives back. The status line's indicator
//! turns while anything here is running, and opens onto the list.
//!
//! - **Cost is the tasks, and there are as many of them as were started.**
//! - **A `Reporter` throttles**: a copy of a thousand small files is not a
//!   thousand actions.
//! - **A task that ends without saying so cannot happen**: a `Reporter` closes
//!   its row when it is dropped, whichever way the work ended.
//! - **What is over at once is never shown.** It is on the list from its start,
//!   so work stuck before its first word is seen too, but only drawn past
//!   [`DELAY`].

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::syntax::Language;
use crate::workers::lsp::Root;

/// The next task id. Never reused, so a late word from a finished job cannot
/// land on a running one.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// How long work has to have been going before it is drawn: a row for every
/// paste of a single file would be a status line that flickers.
pub const DELAY: Duration = Duration::from_millis(200);

/// How many finished tasks stay on the list.
const KEPT: usize = 10;

/// Asks the work to stop, from the UI thread: a store or a send, never a wait.
type Stop = Box<dyn Fn() + Send>;

/// What a job is, before it starts.
pub struct Work {
    /// In the words the row is read with: "Copying src".
    pub what: String,
    /// The size of the work in whatever unit it counts, 0 while unknown.
    total: u64,
    /// The editor's own doing rather than somebody's: gone from the list once
    /// it is over, instead of pushing out what the user asked for.
    passing: bool,
    stop: Option<Stop>,
    /// The language server doing it, whose log says more.
    pub server: Option<(Language, Root)>,
}

impl Work {
    pub fn new(what: impl Into<String>) -> Work {
        Work { what: what.into(), total: 0, passing: false, stop: None, server: None }
    }

    pub fn total(mut self, total: u64) -> Work {
        self.total = total;
        self
    }

    pub fn passing(mut self) -> Work {
        self.passing = true;
        self
    }

    pub fn stopped_by(mut self, stop: impl Fn() + Send + 'static) -> Work {
        self.stop = Some(Box::new(stop));
        self
    }

    /// Stopped by a flag the work looks at as it goes.
    pub fn stopped_at(self, flag: &Arc<AtomicBool>) -> Work {
        let flag = Arc::clone(flag);
        self.stopped_by(move || flag.store(true, Ordering::Relaxed))
    }

    pub fn of_server(mut self, language: Language, root: Root) -> Work {
        self.server = Some((language, root));
        self
    }

    /// List it now.
    pub fn start(self, actions: &Sender<Action>) -> Reporter {
        let mut reporter = self.once_slow(actions);
        reporter.announce();
        reporter
    }

    /// List it at the first [`Reporter::advance`] past [`DELAY`], and never if
    /// it ends before one: for what is done many times a second, where even
    /// saying so would cost. Only for work that does advance.
    pub fn once_slow(self, actions: &Sender<Action>) -> Reporter {
        let now = Instant::now();
        Reporter {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            actions: actions.clone(),
            done: 0,
            total: self.total,
            pending: Some(self),
            since: now,
            last: now,
        }
    }
}

/// How a job ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    Done,
    Stopped,
    Failed(String),
}

impl Ended {
    /// What work that could be stopped at `flag` came to.
    pub fn of<T>(result: &Result<T, impl ToString>, flag: &AtomicBool) -> Ended {
        match result {
            Ok(_) => Ended::Done,
            Err(_) if flag.load(Ordering::Relaxed) => Ended::Stopped,
            Err(why) => Ended::Failed(why.to_string()),
        }
    }
}

/// What a job has to say about itself.
pub enum Step {
    Started { work: Work, since: Instant },
    /// How far it has got, and what it is on right now.
    Advanced { done: u64, total: u64, detail: String },
    /// `None` when it went without saying how.
    Finished(Option<Ended>),
    /// It was only waiting to become another task.
    Withdrawn,
}

/// One thing that is taking time, or took it.
pub struct Task {
    pub id: u64,
    pub work: Work,
    /// What it is on at this moment, usually a file name. Empty until it says.
    pub detail: String,
    done: u64,
    since: Instant,
    /// Whether it has been asked to stop.
    pub stopping: bool,
    /// `None` while it is running.
    pub ended: Option<Ended>,
}

impl Task {
    /// How far along, between 0 and 1; `None` when it never said how big the
    /// work is.
    pub fn fraction(&self) -> Option<f32> {
        match self.work.total {
            0 => None,
            total => Some((self.done as f32 / total as f32).clamp(0.0, 1.0)),
        }
    }

    /// Whether there is any use in offering to stop it.
    pub fn stoppable(&self) -> bool {
        self.work.stop.is_some() && !self.stopping && self.ended.is_none()
    }
}

/// Everything taking time, in the order it was started, and what last did.
///
/// One list for the program rather than one per window: a second window is not
/// a second copy of what the machine is doing.
#[derive(Default)]
pub struct Tasks {
    running: Vec<Task>,
    /// Newest first.
    finished: VecDeque<Task>,
}

impl Tasks {
    /// What has been running long enough to be worth a word.
    pub fn running(&self, now: Instant) -> impl Iterator<Item = &Task> {
        self.running.iter().filter(move |task| now.duration_since(task.since) >= DELAY)
    }

    pub fn finished(&self) -> impl Iterator<Item = &Task> {
        self.finished.iter()
    }

    /// How long until [`Tasks::running`] has one more, if nothing ends first.
    pub fn next_shown(&self, now: Instant) -> Option<Duration> {
        self.running.iter().filter_map(|task| DELAY.checked_sub(now.duration_since(task.since))).filter(|left| !left.is_zero()).min()
    }

    /// How far along everything running is, taken together: the sum of the
    /// parts, since a job of ten files and one of ten thousand are not half the
    /// work each. Those that do not know their size are left out.
    pub fn fraction(&self, now: Instant) -> Option<f32> {
        let sized = self.running(now).filter(|task| task.work.total > 0);
        let (done, total) = sized.fold((0, 0), |(done, total), task| (done + task.done.min(task.work.total), total + task.work.total));
        (total > 0).then(|| done as f32 / total as f32)
    }

    /// The newest that can be stopped.
    pub fn last_stoppable(&self, now: Instant) -> Option<u64> {
        self.running(now).filter(|task| task.stoppable()).last().map(|task| task.id)
    }

    pub fn get(&self, id: u64) -> Option<&Task> {
        self.running.iter().chain(&self.finished).find(|task| task.id == id)
    }

    /// Ask one to stop. It ends when whoever is doing it says so.
    pub fn stop(&mut self, id: u64) {
        let Some(task) = self.running.iter_mut().find(|task| task.id == id) else { return };
        if let Some(stop) = task.work.stop.as_ref().filter(|_| !task.stopping) {
            stop();
            task.stopping = true;
        }
    }

    /// A job saying something.
    pub fn apply(&mut self, id: u64, step: Step) {
        if let Step::Started { work, since } = step {
            return self.running.push(Task { id, work, detail: String::new(), done: 0, since, stopping: false, ended: None });
        }
        let Some(at) = self.running.iter().position(|task| task.id == id) else { return };
        match step {
            Step::Started { .. } => {}
            Step::Advanced { done, total, detail } => {
                let task = &mut self.running[at];
                task.done = done;
                task.work.total = total;
                task.detail = detail;
            }
            Step::Withdrawn => {
                self.running.remove(at);
            }
            Step::Finished(ended) => {
                let mut task = self.running.remove(at);
                let ended = ended.unwrap_or(if task.stopping { Ended::Stopped } else { Ended::Done });
                let unseen = task.since.elapsed() < DELAY && ended == Ended::Done;
                if task.work.passing || unseen {
                    return;
                }
                task.ended = Some(ended);
                task.detail = String::new();
                self.finished.retain(|before| before.work.what != task.work.what);
                self.finished.push_front(task);
                self.finished.truncate(KEPT);
            }
        }
    }
}

/// A worker's end of a task.
///
/// It holds a `Sender<Action>` and nothing else of the editor's: every word of
/// this arrives in `AppState` as an `Action` like any other reply.
pub struct Reporter {
    id: u64,
    actions: Sender<Action>,
    /// What it is, until the list has been told.
    pending: Option<Work>,
    since: Instant,
    /// When the last update went, so the next one can be skipped.
    last: Instant,
    done: u64,
    total: u64,
}

impl std::fmt::Debug for Reporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reporter").field("id", &self.id).finish_non_exhaustive()
    }
}

impl Reporter {
    /// The most often a running job is allowed to say anything.
    const INTERVAL: Duration = Duration::from_millis(50);

    fn say(&self, step: Step) {
        // Nobody left to tell: the editor is going.
        let _ = self.actions.send(Action::Task { id: self.id, step });
    }

    fn announce(&mut self) {
        if let Some(mut work) = self.pending.take() {
            work.total = self.total;
            self.say(Step::Started { work, since: self.since });
        }
    }

    /// Another `by` units of the work are done, and this is what it is on.
    ///
    /// `detail` is a closure because nearly every call is thrown away by the
    /// throttle, and formatting a name per file is not free.
    pub fn advance(&mut self, by: u64, detail: impl FnOnce() -> String) {
        self.reach(self.done + by, self.total, detail);
    }

    /// The same for work that counts for itself.
    pub fn reach(&mut self, done: u64, total: u64, detail: impl FnOnce() -> String) {
        (self.done, self.total) = (done, total);
        if self.pending.is_some() {
            if self.since.elapsed() < DELAY {
                return;
            }
            self.announce();
        } else if self.last.elapsed() < Reporter::INTERVAL {
            return;
        }
        self.last = Instant::now();
        self.say(Step::Advanced { done, total, detail: detail() });
    }

    /// The work turned out to be a different size than was thought.
    pub fn resize(&mut self, total: u64) {
        self.total = total;
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// It is over, and how. Dropping it does for the rest.
    pub fn finish(self, ended: Ended) {
        self.close(Step::Finished(Some(ended)));
    }

    /// Off the list, as if it had never been on it.
    pub fn withdraw(self) {
        self.close(Step::Withdrawn);
    }

    fn close(mut self, step: Step) {
        self.announce();
        // The drop that follows finds nothing under this id any more.
        self.say(step);
    }
}

impl Drop for Reporter {
    fn drop(&mut self) {
        if self.pending.is_none() {
            self.say(Step::Finished(None));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn long_ago() -> Instant {
        Instant::now().checked_sub(DELAY * 2).unwrap()
    }

    fn started(tasks: &mut Tasks, id: u64, work: Work) {
        tasks.apply(id, Step::Started { work, since: long_ago() });
    }

    /// The indicator's number is the work, not the average of the jobs, and a
    /// job that does not know how big it is has no part in it.
    #[test]
    fn the_aggregate_is_the_sum_of_the_work() {
        let mut tasks = Tasks::default();
        started(&mut tasks, 1, Work::new("walking"));
        assert_eq!(tasks.fraction(Instant::now()), None);
        started(&mut tasks, 2, Work::new("small").total(10));
        started(&mut tasks, 3, Work::new("big").total(1000));
        tasks.apply(2, Step::Advanced { done: 10, total: 10, detail: String::new() });
        let fraction = tasks.fraction(Instant::now()).expect("two know their size");
        assert!(fraction < 0.02, "the small one finishing barely moved it: {fraction}");
        assert_eq!(tasks.running(Instant::now()).count(), 3);
    }

    /// What is over at once is never seen, running or finished; what is stuck
    /// before its first word is.
    #[test]
    fn a_quick_job_is_never_shown_and_a_stuck_one_is() {
        let mut tasks = Tasks::default();
        let now = Instant::now();
        tasks.apply(1, Step::Started { work: Work::new("quick"), since: now });
        assert_eq!(tasks.running(now).count(), 0);
        assert_eq!(tasks.next_shown(now), Some(DELAY));
        assert_eq!(tasks.running(now + DELAY).count(), 1);
        assert_eq!(tasks.next_shown(now + DELAY), None);
        tasks.apply(1, Step::Finished(None));
        assert_eq!(tasks.finished().count(), 0);
    }

    /// The last few stay, newest first and each once; the editor's own do not.
    #[test]
    fn what_finished_is_kept_for_a_while() {
        let mut tasks = Tasks::default();
        for id in 0..KEPT as u64 + 3 {
            started(&mut tasks, id, Work::new(format!("job {id}")));
            tasks.apply(id, Step::Finished(None));
        }
        assert_eq!(tasks.finished().count(), KEPT);
        let newest = tasks.finished().next().unwrap().work.what.clone();
        started(&mut tasks, 100, Work::new(newest.clone()));
        tasks.apply(100, Step::Finished(Some(Ended::Failed("no room".into()))));
        assert_eq!(tasks.finished().filter(|task| task.work.what == newest).count(), 1);
        assert_eq!(tasks.finished().next().unwrap().ended, Some(Ended::Failed("no room".into())));
        started(&mut tasks, 101, Work::new("a hover").passing());
        tasks.apply(101, Step::Finished(None));
        assert_eq!(tasks.finished().next().unwrap().id, 100);
    }

    /// Stopping asks once, and the row says so when the work has gone.
    #[test]
    fn a_job_is_stopped_through_its_row() {
        let mut tasks = Tasks::default();
        let flag = Arc::new(AtomicBool::new(false));
        started(&mut tasks, 1, Work::new("copying").stopped_at(&flag));
        started(&mut tasks, 2, Work::new("indexing"));
        assert_eq!(tasks.last_stoppable(Instant::now()), Some(1));
        tasks.stop(2);
        tasks.stop(1);
        assert!(flag.load(Ordering::Relaxed));
        assert_eq!(tasks.last_stoppable(Instant::now()), None);
        assert_eq!(tasks.running(Instant::now()).count(), 2, "it is running until it says otherwise");
        tasks.apply(1, Step::Finished(None));
        assert_eq!(tasks.finished().next().unwrap().ended, Some(Ended::Stopped));
    }

    /// Work that ends without a word closes its row, and says nothing at all
    /// where it was only to be listed once slow.
    #[test]
    fn a_dropped_reporter_finishes_its_task() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut quick = Work::new("Finding").once_slow(&tx);
        quick.advance(1, String::new);
        drop(quick);
        assert!(rx.try_recv().is_err(), "nothing was said about it");

        drop(Work::new("Copying src").start(&tx));
        let mut tasks = Tasks::default();
        let mut steps = 0;
        while let Ok(Action::Task { id, step }) = rx.try_recv() {
            steps += 1;
            tasks.apply(id, step);
        }
        assert_eq!(steps, 2, "opened and closed");
        assert!(tasks.running.is_empty(), "the drop closed it");
    }
}
