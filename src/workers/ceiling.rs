//! The most memory a language server may use on a Mac, which has nothing like the
//! scope Linux keeps one in (`scope`): it is looked at every so often, and ended.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// One that grows without end takes many of these to fill a machine.
const LOOK: Duration = Duration::from_secs(2);

/// Look after the process group `pid` leads until nobody is left in it. What
/// comes back says whether it was ended for its memory.
///
/// `memory_percent` is how much of the machine's memory everything in it may use
/// together, and 0 is no limit.
pub fn over(pid: u32, memory_percent: u8) -> Result<impl FnOnce() -> bool + Send + 'static, String> {
    let most = match memory_percent {
        0 => u64::MAX,
        percent => machines_memory().map_err(|why| why.to_string())? / 100 * u64::from(percent),
    };
    watch(pid, most)
}

fn watch(pid: u32, most: u64) -> Result<impl FnOnce() -> bool + Send + 'static, String> {
    let group = i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw).ok_or("no such process")?;
    let is_over = Arc::new(AtomicBool::new(false));
    if most < u64::MAX {
        let is_over = Arc::clone(&is_over);
        let look = move || {
            loop {
                let there = members(group);
                if there.is_empty() {
                    return;
                }
                if there.into_iter().map(footprint).sum::<u64>() > most {
                    // Said first: whoever asks does so because it has ended.
                    is_over.store(true, Ordering::Release);
                    if let Err(why) = rustix::process::kill_process_group(group, rustix::process::Signal::KILL) {
                        eprintln!("{pid} uses too much memory and cannot be ended: {why}");
                    }
                    return;
                }
                std::thread::sleep(LOOK);
            }
        };
        std::thread::Builder::new().name("lsp-memory".into()).spawn(look).map_err(|why| why.to_string())?;
    }
    Ok(move || is_over.load(Ordering::Acquire))
}

fn machines_memory() -> std::io::Result<u64> {
    let mut bytes = 0u64;
    let mut long = size_of::<u64>();
    // SAFETY: the name ends in a zero, and the answer is the eight bytes there is room for.
    match unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&raw mut bytes).cast(), &mut long, std::ptr::null_mut(), 0) } {
        0 => Ok(bytes),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Everything in a group, whoever started it.
fn members(group: rustix::process::Pid) -> Vec<libc::pid_t> {
    let mut pids = vec![0; 1024];
    let room = (pids.len() * size_of::<libc::pid_t>()) as libc::c_int;
    // SAFETY: no more is written than there is room for.
    let found = unsafe { libc::proc_listpgrppids(group.as_raw_nonzero().get(), pids.as_mut_ptr().cast(), room) };
    pids.truncate(usize::try_from(found).unwrap_or(0));
    pids.retain(|pid| *pid > 0);
    pids
}

/// What the system counts against a process, as Activity Monitor shows it; one
/// that has just ended has none.
fn footprint(pid: libc::pid_t) -> u64 {
    // SAFETY: plain numbers, for which zero is one.
    let mut used: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    // SAFETY: the structure this version is documented to fill.
    match unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, (&raw mut used).cast()) } {
        0 => used.ri_phys_footprint,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::PATIENCE;
    use crate::workers::program::Running;
    use std::process::{Command, Stdio};
    use std::time::Instant;

    /// What it started is counted, and ends with it.
    #[test]
    fn what_uses_too_much_is_ended_and_what_does_not_is_let_be() {
        const MB: u64 = 1024 * 1024;
        let started = |most: u64| {
            let script = r#"perl -e '$x = "a" x 300e6; sleep 600' & wait"#;
            let running = Running::start_owned(Command::new("sh").args(["-c", script]).stdin(Stdio::null())).unwrap();
            let said = watch(running.id(), most).unwrap();
            (running, said)
        };
        let (mut little, was_little) = started(u64::from(u32::MAX));
        let (mut much, was_much) = started(100 * MB);
        let used = |running: &Running| members(rustix::process::Pid::from_raw(running.id() as i32).unwrap()).into_iter().map(footprint).sum::<u64>();
        let until = Instant::now() + PATIENCE;
        while much.try_wait().unwrap().is_none() {
            assert!(Instant::now() < until, "still there, with {}", used(&much));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(was_much());
        // It takes its memory when it gets to run, which may be after the other has ended.
        while used(&little) < 200 * MB {
            assert!(Instant::now() < until, "what it started is not counted, with {}", used(&little));
            std::thread::sleep(Duration::from_millis(50));
        }
        // Looked at once more with all of it.
        std::thread::sleep(LOOK + LOOK / 2);
        assert!(little.try_wait().unwrap().is_none(), "ended though it may use this much");
        assert!(!was_little());
        little.kill_all();
        little.wait().unwrap();
        assert!(machines_memory().unwrap() > 1024 * MB);
    }
}
