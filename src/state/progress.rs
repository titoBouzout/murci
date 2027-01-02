//! What is taking time, how far along it is, and how to stop it.
//!
//! Whatever can outlive [`DELAY`] is listed here, no matter which part of the
//! editor is doing it: whoever does the work describes it as [`Work`] and holds
//! the [`Reporter`] that starting it gives back. The status line's indicator
//! is colored while anything here is running, and opens onto the list.
//!
//! - **Cost is the tasks, and there are as many of them as were started.**
//! - **A `Reporter` throttles**: a copy of a thousand small files is not a
//!   thousand actions.
//! - **A task that ends without saying so cannot happen**: a `Reporter` closes
//!   its row when it is dropped, whichever way the work ended.
//! - **What is over at once is never shown running.** It is on the list from its start,
//!   so work stuck before its first word is seen too, but only drawn past
//!   [`DELAY`].

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;

use crate::state::action::Action;
use crate::user::settings::Background;
use crate::workers::lsp::Key;

/// The next task id. Never reused, so a late word from a finished job cannot
/// land on a running one.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// How long work has to have been going before it is drawn: a row for every
/// paste of a single file would be a status line that flickers.
pub const DELAY: Duration = Duration::from_millis(200);

/// How many finished tasks stay on the list.
const KEPT: usize = 20;

/// Asks the work to stop, from the UI thread: a store or a send, never a wait.
type Stop = Box<dyn Fn() + Send>;

/// What a job is, before it starts.
pub struct Work {
    /// In the words the row is read with: "Copying src".
    pub what: String,
    /// The size of the work in whatever unit it counts, 0 while unknown.
    total: u64,
    /// The editor's own doing rather than somebody's: `background_tasks` says
    /// whether it is listed, and whether it is kept though it was never seen.
    passing: bool,
    stop: Option<Stop>,
    /// The language server doing it, whose log says more.
    pub server: Option<Key>,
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

    pub fn of_server(mut self, by: Key) -> Work {
        self.server = Some(by);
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
            last: None,
            failed: None,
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

impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ended::Done => f.write_str("done"),
            Ended::Stopped => f.write_str("stopped"),
            Ended::Failed(why) => write!(f, "failed: {why}"),
        }
    }
}

/// What a job has to say about itself.
pub enum Step {
    Started { work: Work, since: Instant },
    /// How far it has got, and what it is on right now.
    Advanced { done: u64, total: u64, detail: String },
    /// It turned out to be something else than was thought.
    Renamed(String),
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
    ended_at: Option<Instant>,
    /// Whether it has been asked to stop.
    pub stopping: bool,
    /// `None` while it is running.
    pub ended: Option<Ended>,
    /// How many of the same ended before it, and what they took together: the
    /// list has one row for all of them.
    before: (u32, Duration),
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

    /// How long it took, or has been taking.
    pub fn taken(&self, now: Instant) -> Duration {
        self.ended_at.unwrap_or(now).saturating_duration_since(self.since)
    }

    /// How often it was done, this time included.
    pub fn times(&self) -> u32 {
        self.before.0 + 1
    }

    /// How long it takes, over all of those.
    pub fn average(&self, now: Instant) -> Duration {
        (self.before.1 + self.taken(now)) / self.times()
    }

    /// Whether it is somebody's doing, or the editor's own and those are wanted.
    fn wanted(&self, background: Background) -> bool {
        !self.work.passing || background != Background::Never
    }

    /// Whether there is any use in offering to stop it.
    pub fn stoppable(&self) -> bool {
        self.work.stop.is_some() && !self.stopping && self.ended.is_none()
    }
}

/// How long, as a person reads it: in the unit that suits it, and finer the
/// shorter it is.
pub fn spoken(taken: Duration) -> String {
    let (micros, millis, seconds) = (taken.as_micros(), taken.as_millis(), taken.as_secs());
    let (minutes, hours) = (seconds / 60, seconds / 3600);
    match seconds {
        0 if millis < 10 => format!("{millis}.{} ms", micros % 1000 / 100),
        0 => format!("{millis} ms"),
        1..10 => format!("{seconds}.{} s", taken.subsec_millis() / 100),
        10..60 => format!("{seconds} s"),
        60..3600 => format!("{minutes} min {} s", seconds % 60),
        3600..86_400 => format!("{hours} h {} min", minutes % 60),
        _ => format!("{} d {} h", hours / 24, hours % 24),
    }
}

/// What is written down of a task that ended.
pub struct Over {
    pub line: String,
    pub took: Duration,
    /// Whether the user wants to hear of such a task. What is not is for
    /// `murci.log` alone.
    pub is_listed: bool,
    /// Whether `murci.log` has it. What the editor does by itself in no time is
    /// not for a file: writing it is such a thing too, and would go on forever.
    pub is_kept: bool,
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
    pub fn running(&self, now: Instant, background: Background) -> impl Iterator<Item = &Task> {
        self.running.iter().filter(move |task| task.wanted(background) && now.duration_since(task.since) >= DELAY)
    }

    pub fn finished(&self, background: Background) -> impl DoubleEndedIterator<Item = &Task> {
        self.finished.iter().filter(move |task| task.wanted(background))
    }

    /// How long until [`Tasks::running`] has one more, if nothing ends first.
    pub fn next_shown(&self, now: Instant, background: Background) -> Option<Duration> {
        self.running.iter().filter(|task| task.wanted(background)).filter_map(|task| DELAY.checked_sub(now.duration_since(task.since))).filter(|left| !left.is_zero()).min()
    }

    /// The newest that can be stopped.
    pub fn last_stoppable(&self, now: Instant, background: Background) -> Option<u64> {
        self.running(now, background).filter(|task| task.stoppable()).last().map(|task| task.id)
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

    /// A job saying something. Answers what to write down when that was its end:
    /// for one to remember, one that took time and one that failed.
    pub fn apply(&mut self, id: u64, step: Step, background: Background) -> Option<Over> {
        if let Step::Started { work, since } = step {
            self.running.push(Task { id, work, detail: String::new(), done: 0, since, ended_at: None, stopping: false, ended: None, before: Default::default() });
            return None;
        }
        let at = self.running.iter().position(|task| task.id == id)?;
        match step {
            Step::Started { .. } => {}
            Step::Advanced { done, total, detail } => {
                let task = &mut self.running[at];
                task.done = done;
                task.work.total = total;
                task.detail = detail;
            }
            Step::Renamed(what) => self.running[at].work.what = what,
            Step::Withdrawn => {
                self.running.remove(at);
            }
            Step::Finished(ended) => {
                let mut task = self.running.remove(at);
                let ended = ended.unwrap_or(if task.stopping { Ended::Stopped } else { Ended::Done });
                let now = Instant::now();
                task.ended_at = Some(now);
                let took = task.taken(now);
                let is_seen = took >= DELAY || background == Background::Always;
                let is_listed = task.wanted(background) && (!task.work.passing || is_seen);
                let is_kept = is_listed && !task.work.passing || took >= DELAY || matches!(ended, Ended::Failed(_));
                let over = (is_listed || is_kept).then(|| Over { line: format!("{}: {ended}", task.work.what), took, is_listed, is_kept });
                if !is_listed {
                    return over;
                }
                task.ended = Some(ended);
                task.detail = String::new();
                if let Some(at) = self.finished.iter().position(|before| before.work.what == task.work.what)
                    && let Some(before) = self.finished.remove(at)
                {
                    task.before = (before.times(), before.before.1 + before.taken(now));
                }
                self.finished.push_front(task);
                self.finished.truncate(KEPT);
                return over;
            }
        }
        None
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
    last: Option<Instant>,
    done: u64,
    total: u64,
    /// What it was told went wrong.
    failed: Option<String>,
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
        } else if self.last.is_some_and(|last| last.elapsed() < Reporter::INTERVAL) {
            return;
        }
        self.last = Some(Instant::now());
        self.say(Step::Advanced { done, total, detail: detail() });
    }

    /// The work turned out to be another than was thought.
    pub fn rename(&mut self, work: Work) {
        match &mut self.pending {
            Some(pending) => *pending = work,
            None => self.say(Step::Renamed(work.what)),
        }
    }

    /// The work turned out to be a different size than was thought.
    pub fn resize(&mut self, total: u64) {
        self.total = total;
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// Tell the user what went wrong, and end as failed of it.
    pub fn fail(&mut self, why: impl Into<String>) {
        let why = why.into();
        // Nobody left to tell: the editor is going.
        let _ = self.actions.send(Action::Error(why.clone()));
        self.failed(why);
    }

    /// End as failed of what the user is told some other way.
    pub fn failed(&mut self, why: impl Into<String>) {
        self.failed = Some(why.into());
    }

    /// It is over, and how. Dropped instead, it is done, or stopped if it was
    /// asked to: what ends any other way says so.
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
            let failed = self.failed.take().map(Ended::Failed);
            self.say(Step::Finished(failed));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOW: Background = Background::Slow;

    fn long_ago() -> Instant {
        Instant::now().checked_sub(DELAY * 2).unwrap()
    }

    fn started(tasks: &mut Tasks, id: u64, work: Work) {
        tasks.apply(id, Step::Started { work, since: long_ago() }, SLOW);
    }

    #[test]
    fn a_time_is_said_in_the_unit_that_suits_it() {
        let day = 86_400_000_000;
        for (micros, said) in [
            (0, "0.0 ms"), (450, "0.4 ms"), (9_990, "9.9 ms"), (350_000, "350 ms"), (999_999, "999 ms"), (1_250_000, "1.2 s"), (9_999_000, "9.9 s"),
            (59_999_000, "59 s"), (125_000_000, "2 min 5 s"), (3_780_000_000, "1 h 3 min"), (day + 7_200_000_000, "1 d 2 h"),
        ] {
            assert_eq!(spoken(Duration::from_micros(micros)), said);
        }
    }

    /// What is over at once is never seen running, and afterwards only where
    /// somebody asked for it; what is stuck before its first word is.
    #[test]
    fn a_quick_job_is_never_shown_and_a_stuck_one_is() {
        let mut tasks = Tasks::default();
        let now = Instant::now();
        tasks.apply(1, Step::Started { work: Work::new("quick"), since: now }, SLOW);
        assert_eq!(tasks.running(now, SLOW).count(), 0);
        assert_eq!(tasks.next_shown(now, SLOW), Some(DELAY));
        assert_eq!(tasks.running(now + DELAY, SLOW).count(), 1);
        assert_eq!(tasks.next_shown(now + DELAY, SLOW), None);
        tasks.apply(1, Step::Finished(None), SLOW);
        tasks.apply(2, Step::Started { work: Work::new("a hover").passing(), since: now }, SLOW);
        tasks.apply(2, Step::Finished(None), SLOW);
        assert_eq!(tasks.finished(SLOW).map(|task| task.id).collect::<Vec<_>>(), [1]);
    }

    /// The last few stay, newest first and each once, whoever asked.
    #[test]
    fn what_finished_is_kept_for_a_while() {
        let mut tasks = Tasks::default();
        for id in 0..KEPT as u64 + 3 {
            started(&mut tasks, id, Work::new(format!("job {id}")));
            tasks.apply(id, Step::Finished(None), SLOW);
        }
        assert_eq!(tasks.finished(SLOW).count(), KEPT);
        let newest = tasks.finished(SLOW).next().unwrap().work.what.clone();
        started(&mut tasks, 100, Work::new(newest.clone()));
        tasks.apply(100, Step::Finished(Some(Ended::Failed("no room".into()))), SLOW);
        assert_eq!(tasks.finished(SLOW).filter(|task| task.work.what == newest).count(), 1);
        assert_eq!(tasks.finished(SLOW).next().unwrap().ended, Some(Ended::Failed("no room".into())));
        started(&mut tasks, 101, Work::new("a hover").passing());
        tasks.apply(101, Step::Finished(None), SLOW);
        assert_eq!(tasks.finished(SLOW).next().unwrap().id, 101, "it was seen running");
    }

    /// What was done again and again is one row, which says how often and how
    /// long it takes.
    #[test]
    fn what_is_done_again_is_counted() {
        let mut tasks = Tasks::default();
        let now = Instant::now();
        for (id, seconds) in [(1, 10), (2, 20), (3, 60)] {
            let since = now.checked_sub(Duration::from_secs(seconds)).unwrap();
            tasks.apply(id, Step::Started { work: Work::new("Pull"), since }, SLOW);
            tasks.apply(id, Step::Finished(None), SLOW);
        }
        let [pull] = tasks.finished(SLOW).collect::<Vec<_>>()[..] else { panic!("one row") };
        assert_eq!((pull.id, pull.times(), pull.average(now).as_secs()), (3, 3, 30));
        assert_eq!(pull.taken(now).as_secs(), 60);
    }

    /// Stopping asks once, and the row says so when the work has gone.
    #[test]
    fn a_job_is_stopped_through_its_row() {
        let mut tasks = Tasks::default();
        let flag = Arc::new(AtomicBool::new(false));
        started(&mut tasks, 1, Work::new("copying").stopped_at(&flag));
        started(&mut tasks, 2, Work::new("indexing"));
        assert_eq!(tasks.last_stoppable(Instant::now(), SLOW), Some(1));
        tasks.stop(2);
        tasks.stop(1);
        assert!(flag.load(Ordering::Relaxed));
        assert_eq!(tasks.last_stoppable(Instant::now(), SLOW), None);
        assert_eq!(tasks.running(Instant::now(), SLOW).count(), 2, "it is running until it says otherwise");
        tasks.apply(1, Step::Finished(None), SLOW);
        assert_eq!(tasks.finished(SLOW).next().unwrap().ended, Some(Ended::Stopped));
    }

    /// Work that ends without a word closes its row, and says nothing at all
    /// where it was only to be listed once slow.
    #[test]
    fn a_dropped_reporter_finishes_its_task() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut quick = Work::new("Finding").once_slow(&tx);
        // Quick however slow the machine is.
        quick.since = Instant::now() + Duration::from_secs(3600);
        quick.advance(1, String::new);
        drop(quick);
        assert!(rx.try_recv().is_err(), "nothing was said about it");

        let mut copying = Work::new("Copying src").start(&tx);
        copying.advance(1, || "a first word is never too soon".into());
        drop(copying);
        let mut tasks = Tasks::default();
        let mut steps = 0;
        while let Ok(Action::Task { id, step }) = rx.try_recv() {
            steps += 1;
            tasks.apply(id, step, SLOW);
        }
        assert_eq!(steps, 3, "opened, heard and closed");
        assert!(tasks.running.is_empty(), "the drop closed it");
    }

    /// The editor's own are left out altogether, kept if seen, or all kept.
    #[test]
    fn background_tasks_are_listed_as_asked() {
        for (background, running, kept) in [(Background::Never, 1, 1), (Background::Slow, 2, 2), (Background::Always, 2, 3)] {
            let mut tasks = Tasks::default();
            for (id, passing, since) in [(1, false, long_ago()), (2, true, long_ago()), (3, true, Instant::now())] {
                let work = Work::new(format!("job {id}"));
                let work = if passing { work.passing() } else { work };
                tasks.apply(id, Step::Started { work, since }, background);
            }
            assert_eq!(tasks.running(Instant::now(), background).count(), running);
            let told = (1..=3).filter(|id| tasks.apply(*id, Step::Finished(None), background).is_some_and(|over| over.is_listed)).count();
            assert_eq!((told, tasks.finished(background).count()), (kept, kept));
        }
        // One nobody wants to hear of is written down when it fails, or is slow.
        for (since, ended, is_noted) in [(long_ago(), None, true), (Instant::now(), None, false), (Instant::now(), Some(Ended::Failed("no".into())), true)] {
            let mut tasks = Tasks::default();
            tasks.apply(1, Step::Started { work: Work::new("job").passing(), since }, Background::Never);
            let over = tasks.apply(1, Step::Finished(ended), Background::Never);
            assert_eq!(over.map(|over| over.is_listed), is_noted.then_some(false));
        }
        // With all of them asked for, a quick one is listed and not in the file.
        for (since, is_passing, is_kept) in [(Instant::now(), true, false), (long_ago(), true, true), (Instant::now(), false, true)] {
            let mut tasks = Tasks::default();
            let work = Work::new("job");
            tasks.apply(1, Step::Started { work: if is_passing { work.passing() } else { work }, since }, Background::Always);
            let over = tasks.apply(1, Step::Finished(None), Background::Always).expect("listed");
            assert!(over.is_listed);
            assert_eq!(over.is_kept, is_kept);
        }
        // Turned off later, what was kept is left out.
        let mut tasks = Tasks::default();
        started(&mut tasks, 1, Work::new("indexing").passing());
        tasks.apply(1, Step::Finished(None), SLOW);
        assert_eq!(tasks.finished(Background::Never).count(), 0);
    }

    /// What it tells the user went wrong is what its row says.
    #[test]
    fn a_failure_is_told_and_kept() {
        let (tx, rx) = crossbeam_channel::unbounded();
        Work::new("Saving").start(&tx).fail("no room");
        let said: Vec<Action> = rx.try_iter().collect();
        assert!(said.iter().any(|action| matches!(action, Action::Error(why) if why == "no room")));
        assert!(matches!(said.last(), Some(Action::Task { step: Step::Finished(Some(Ended::Failed(why))), .. }) if why == "no room"));
    }
}
