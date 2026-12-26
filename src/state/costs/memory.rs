use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicUsize, Ordering::Relaxed};

const THREADS: usize = 128;
/// Blocks this large are remembered with who asked for them.
const LARGE: usize = 200_000;
/// How much more the large blocks have to hold before who holds them is noted again.
const NOTED_EVERY: usize = 1_000_000;

/// The system's allocator, counting. In only with the `count-memory` feature,
/// which `make bench-memory` asks for: a backtrace per large block is dear.
struct Counting {
    live: AtomicIsize,
    peak: AtomicIsize,
    /// Allocated less freed by each thread, with its id beside it.
    by_thread: [(AtomicI32, AtomicIsize); THREADS],
    threads: AtomicUsize,
    large: Mutex<BTreeMap<usize, Block>>,
    noted: Mutex<Noted>,
}

struct Block {
    size: usize,
    from: String,
}

/// Who held the large blocks when they were at their most.
struct Noted {
    size: usize,
    holders: String,
}

#[cfg_attr(feature = "count-memory", global_allocator)]
static COUNTING: Counting = Counting {
    live: AtomicIsize::new(0),
    peak: AtomicIsize::new(0),
    by_thread: [const { (AtomicI32::new(0), AtomicIsize::new(0)) }; THREADS],
    threads: AtomicUsize::new(0),
    large: Mutex::new(BTreeMap::new()),
    noted: Mutex::new(Noted { size: 0, holders: String::new() }),
};

unsafe extern "C" {
    safe fn gettid() -> i32;
}

thread_local! {
    static SLOT: Cell<Option<usize>> = const { Cell::new(None) };
    /// Set while the counting itself allocates, which is not the editor's.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

impl Counting {
    /// This thread's row of `by_thread`; the last is shared by any past the end.
    fn slot(&self) -> usize {
        let slot = SLOT.try_with(|slot| {
            slot.get().unwrap_or_else(|| {
                let next = self.threads.fetch_add(1, Relaxed).min(THREADS - 1);
                self.by_thread[next].0.store(gettid(), Relaxed);
                slot.set(Some(next));
                next
            })
        });
        slot.unwrap_or(THREADS - 1)
    }

    fn count(&self, change: isize) {
        if INSIDE.get() {
            return;
        }
        self.by_thread[self.slot()].1.fetch_add(change, Relaxed);
        let live = self.live.fetch_add(change, Relaxed) + change;
        self.peak.fetch_max(live, Relaxed);
    }

    fn took(&self, block: *mut u8, size: usize) {
        if size >= LARGE && !block.is_null() {
            uncounted(|| self.remember(block, size));
        }
    }

    fn gave_back(&self, block: *mut u8, size: usize) {
        if size >= LARGE {
            uncounted(|| drop(self.large.lock().unwrap().remove(&(block as usize))));
        }
    }

    fn remember(&self, block: *mut u8, size: usize) {
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let callers: Vec<&str> = trace
            .lines()
            .filter_map(|line| line.trim().split_once(": ").map(|(_, name)| name))
            .filter(|name| !["alloc::", "costs::memory", "backtrace"].iter().any(|ours| name.contains(ours)))
            .take(9)
            .collect();
        let mut large = self.large.lock().unwrap();
        large.insert(block as usize, Block { size, from: callers.join(" < ") });
        let held: usize = large.values().map(|block| block.size).sum();
        let mut noted = self.noted.lock().unwrap();
        if held > noted.size + NOTED_EVERY {
            *noted = Noted { size: held, holders: holders(&large) };
        }
    }

    fn report(&self, what: &str) {
        let threads: Vec<String> = self.by_thread[..self.threads.load(Relaxed).min(THREADS)]
            .iter()
            .map(|(id, net)| (id.load(Relaxed), net.load(Relaxed) / 1024))
            .filter(|(_, net)| net.abs() > 200)
            .map(|(id, net)| {
                let name = std::fs::read_to_string(format!("/proc/self/task/{id}/comm"));
                format!("{} {net}", name.as_deref().map_or("(gone)", str::trim))
            })
            .collect();
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let resident = status.lines().find_map(|line| line.strip_prefix("RssAnon:")).unwrap().trim();
        println!(
            "{what:<32} live {:>7} KB, peak {:>7} KB, anonymous {resident} with the symbols backtraces read",
            self.live.load(Relaxed) / 1024,
            self.peak.load(Relaxed) / 1024
        );
        println!("    allocated less freed, KB by thread: {}", threads.join(", "));
        uncounted(|| {
            let mut noted = self.noted.lock().unwrap();
            print!("{}", noted.holders);
            *noted = Noted { size: 0, holders: String::new() };
        });
    }
}

/// Do the counting's own work, unless this is already part of it.
fn uncounted(work: impl FnOnce()) {
    if !INSIDE.replace(true) {
        work();
        INSIDE.set(false);
    }
}

/// The large blocks by who asked for them, those holding the most first.
fn holders(large: &BTreeMap<usize, Block>) -> String {
    let mut by_caller: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for block in large.values() {
        let (size, count) = by_caller.entry(&block.from).or_default();
        *size += block.size;
        *count += 1;
    }
    let mut by_caller: Vec<_> = by_caller.into_iter().collect();
    by_caller.sort_by_key(|(_, (size, _))| std::cmp::Reverse(*size));
    let rows = by_caller.iter().take(10);
    rows.map(|(from, (size, count))| format!("    {:>7} KB in {count}: {from}\n", size / 1024)).collect()
}

// SAFETY: every call is the system allocator's, with the arguments it was given.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.count(layout.size() as isize);
        let block = unsafe { System.alloc(layout) };
        self.took(block, layout.size());
        block
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        self.count(-(layout.size() as isize));
        self.gave_back(block, layout.size());
        unsafe { System.dealloc(block, layout) }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        self.count(size as isize - layout.size() as isize);
        self.gave_back(block, layout.size());
        let block = unsafe { System.realloc(block, layout, size) };
        self.took(block, size);
        block
    }
}

/// What the heap holds as files are opened, scrolled, typed in and closed.
#[test]
#[ignore = "a measurement, not an assertion: make bench-memory"]
fn what_memory_is_held() {
    assert!(COUNTING.live.load(Relaxed) > 0, "nothing is counted without the count-memory feature: make bench-memory");
    let wait = Duration::from_millis(5);
    let idle = |bench: &mut Bench| {
        for _ in 0..100 {
            bench.frame();
            std::thread::sleep(wait);
        }
    };
    COUNTING.report("start");
    let mut bench = Bench::new();
    crate::ui::icon::install(&bench.ctx, &Default::default(), &[]);
    idle(&mut bench);
    COUNTING.report("no file open");

    let files = std::env::var("MURCI_BENCH_FILES").unwrap_or_else(|_| "src/state/mod.rs".into());
    let mut last = None;
    for file in files.split(',') {
        let name = Path::new(file).file_name().unwrap().to_str().unwrap();
        let (doc, tab) = bench.open(name, Rope::from_str(&std::fs::read_to_string(file).unwrap()));
        COUNTING.report(&format!("{name} read"));
        bench.until_coloured(doc, wait);
        idle(&mut bench);
        COUNTING.report(&format!("{name} coloured"));
        last = Some((doc, tab));
    }
    let (doc, tab) = last.expect("a file to open");

    for line in (0..bench.state.docs[doc].text.len_lines()).step_by(40) {
        bench.apply(Action::GotoLine { tab, line });
        bench.frame();
    }
    bench.until_coloured(doc, wait);
    COUNTING.report("scrolled through the last");

    for i in 0..3000 {
        bench.apply(Action::Edit { tab, op: EditOp::Insert(if i % 10 == 9 { "\n" } else { "x" }.into()) });
        bench.frame();
    }
    bench.until_coloured(doc, wait);
    COUNTING.report("typed in it");

    while bench.state.win().tabs.len() > 1 {
        bench.apply(Action::CloseTab(0));
        bench.frame();
    }
    idle(&mut bench);
    COUNTING.report("closed all but one");
}
