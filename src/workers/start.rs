//! Every job here starts through [`start`]. A system may have no thread to give,
//! with too many programs open, and `std::thread::spawn` ends the editor then,
//! with whatever was typed in it.

use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

use crate::state::action::Action;
use crate::state::progress::Work;

struct Job {
    name: &'static str,
    run: Box<dyn FnOnce() + Send>,
}

/// Where a job goes that was given no thread.
static REFUSED: OnceLock<Sender<Job>> = OnceLock::new();

/// How long until a refused job is tried again.
const AGAIN: Duration = Duration::from_millis(100);

/// Have a thread ready to keep what is refused, while there is one to be had.
pub fn prepare(actions: &Sender<Action>) {
    REFUSED.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded();
        let actions = actions.clone();
        std::thread::spawn(move || keep(rx, on_a_thread, &actions));
        tx
    });
}

/// Run `job` on a thread of its own, once the system has one.
pub fn start(name: &'static str, job: impl FnOnce() + Send + 'static) {
    let Err((job, why)) = tried(Job { name, run: Box::new(job) }, on_a_thread) else { return };
    eprintln!("{name} waits for a thread: {why}");
    // Nobody keeps it only before there are any workers, with nothing open yet.
    if let Some(refused) = REFUSED.get() {
        let _ = refused.send(job);
    }
}

/// `work` done on each of `items` at once, answered in their order: by this
/// thread, and by as many more as there are items and the system has.
pub fn at_once<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let some = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(at) else { return done };
            done.push((at, work(item)));
        }
    };
    let mut done = std::thread::scope(|scope| {
        let others: Vec<_> = (1..items.len()).map_while(|_| std::thread::Builder::new().spawn_scoped(scope, some).ok()).collect();
        let mut done = some();
        for other in others {
            done.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        done
    });
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, done)| done).collect()
}

fn on_a_thread(name: &str, run: Box<dyn FnOnce() + Send>) -> io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(run).map(drop)
}

/// The job itself, back from a thread there was none of.
fn tried(job: Job, begin: impl Fn(&str, Box<dyn FnOnce() + Send>) -> io::Result<()>) -> Result<(), (Job, io::Error)> {
    let name = job.name;
    // What is refused is dropped by whoever refused it.
    let held = Arc::new(Mutex::new(Some(job.run)));
    let taken = held.clone();
    let take = |held: &Mutex<Option<Box<dyn FnOnce() + Send>>>| held.lock().unwrap_or_else(PoisonError::into_inner).take();
    let run = move || {
        let run = take(&taken);
        if let Some(run) = run {
            run();
        }
    };
    match begin(name, Box::new(run)) {
        Ok(()) => Ok(()),
        Err(why) => match take(&held) {
            Some(run) => Err((Job { name, run }, why)),
            None => Ok(()),
        },
    }
}

fn keep(refused: Receiver<Job>, begin: impl Fn(&str, Box<dyn FnOnce() + Send>) -> io::Result<()> + Copy, actions: &Sender<Action>) {
    while let Ok(first) = refused.recv() {
        let _row = Work::new("Waiting for the system to have a thread").start(actions);
        let mut waiting = std::collections::VecDeque::from([first]);
        while let Some(job) = waiting.pop_front() {
            if let Err((job, _)) = tried(job, begin) {
                waiting.push_front(job);
                std::thread::sleep(AGAIN);
            }
            waiting.extend(refused.try_iter());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With no thread to be had a job is late, and neither lost nor the end of
    /// the editor; those behind it keep their order.
    #[test]
    fn a_job_refused_a_thread_is_done_when_there_is_one() {
        let refusals = AtomicUsize::new(3);
        let begin = |name: &str, run: Box<dyn FnOnce() + Send>| match refusals.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| left.checked_sub(1)) {
            Ok(_) => Err(io::Error::from(io::ErrorKind::WouldBlock)),
            Err(_) => on_a_thread(name, run),
        };
        let (done, seen) = crossbeam_channel::unbounded();
        let job = |n: usize| {
            let done = done.clone();
            Job { name: "test", run: Box::new(move || done.send(n).unwrap()) }
        };
        let (first, why) = tried(job(1), begin).err().unwrap();
        assert_eq!(why.kind(), io::ErrorKind::WouldBlock);
        let (tx, rx) = crossbeam_channel::unbounded();
        tx.send(first).unwrap();
        tx.send(job(2)).unwrap();
        drop(tx);
        let (actions, said) = crossbeam_channel::unbounded();
        keep(rx, begin, &actions);
        let mut both: Vec<usize> = (0..2).map(|_| seen.recv_timeout(Duration::from_secs(5)).unwrap()).collect();
        both.sort_unstable();
        assert_eq!(both, [1, 2]);
        assert_eq!(refusals.load(Ordering::Relaxed), 0);
        assert!(said.try_iter().any(|action| matches!(action, Action::Task { .. })), "and it is listed");
    }

    /// The same with a system that really has none, in a process of its own: how
    /// many there may be is said of all a user runs.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_system_out_of_threads_ends_nothing() {
        use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
        const INSIDE: &str = "TEST_WITH_NO_THREADS";
        if std::env::var_os(INSIDE).is_none() {
            let name = std::thread::current().name().unwrap().to_string();
            let mut again = std::process::Command::new(std::env::current_exe().unwrap());
            let out = again.args(["--exact", &name, "--nocapture"]).env(INSIDE, "1").output().unwrap();
            return assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        }
        let (actions, _heard) = crossbeam_channel::unbounded();
        prepare(&actions);
        let was = getrlimit(Resource::Nproc);
        setrlimit(Resource::Nproc, Rlimit { current: Some(1), ..was }).unwrap();
        // Nobody limits an administrator.
        let is_out = std::thread::Builder::new().spawn(|| ()).is_err();
        assert!(is_out || rustix::process::getuid().is_root());
        let (done, seen) = crossbeam_channel::unbounded();
        for n in 0..3 {
            let done = done.clone();
            start("test", move || done.send(n).unwrap());
        }
        assert_eq!(at_once(&[1, 2, 3], |n| n * 2), [2, 4, 6], "by this thread alone");
        assert_eq!(seen.recv_timeout(AGAIN * 3).is_err(), is_out);
        setrlimit(Resource::Nproc, was).unwrap();
        let late = (0..3).filter(|_| seen.recv_timeout(Duration::from_secs(20)).is_ok()).count();
        assert_eq!(late, 2 + usize::from(is_out));
    }

    #[test]
    fn what_is_done_at_once_is_answered_in_order() {
        assert_eq!(at_once(&[3, 1, 2], |n| { std::thread::sleep(Duration::from_millis(n * 5)); n * 2 }), [6, 2, 4]);
        assert!(at_once(&[], |n: &u32| *n).is_empty());
    }
}
