use super::*;
use crate::state::needle::{Matching, Query};

/// What the process holds and the most it held, in MB, since last asked.
fn resident() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name)).unwrap_or("0");
        line.trim().trim_end_matches(" kB").parse::<usize>().unwrap_or(0) / 1024
    };
    // The mark starts again from here; a kernel without it goes on counting.
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    format!("holds {} MB, peak {} MB", field("VmRSS:"), field("VmHWM:"))
}

/// By when a long text let go of has been given back (`workers::release`).
const RELEASED: Duration = Duration::from_millis(1500);

fn say(what: &str, took: Duration) {
    println!("{what:<34} {:>9.1} ms   {}", us(took) / 1e3, resident());
}

/// What the threads of this process have worked, all told.
fn worked() -> Duration {
    rustix::time::Timespec::try_into(rustix::time::clock_gettime(rustix::time::ClockId::ProcessCPUTime)).unwrap_or_default()
}

/// Frames until nothing works behind them, and the work done meanwhile.
fn settle(bench: &mut Bench) -> Duration {
    let start = worked();
    loop {
        bench.frame();
        let before = worked();
        std::thread::sleep(Duration::from_millis(50));
        if worked() - before < Duration::from_millis(2) {
            return before - start;
        }
    }
}

/// What a file costs from being asked for to being closed, on the UI thread
/// and behind it. `MURCI_BENCH_FILES` names the files.
#[test]
#[ignore = "a measurement, not an assertion: make bench-open"]
fn what_opening_a_file_costs() {
    let files = std::env::var("MURCI_BENCH_FILES").unwrap_or_else(|_| "src/state/mod.rs".into());
    let wait = Duration::from_micros(200);
    for file in files.split(',') {
        let mut bench = Bench::new();
        crate::ui::icon::install(&bench.ctx, &Default::default(), &[]);
        for _ in 0..50 {
            bench.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        println!("{file}: {}", resident());
        let path = crate::disk::real(std::path::Path::new(file)).unwrap();

        let start = Instant::now();
        bench.workers.fs.read_file(path.clone(), true, None, true);
        let reply = loop {
            let action = bench.replies.recv_timeout(Duration::from_secs(120)).expect("a file");
            if matches!(action, Action::FileLoaded { .. }) {
                break action;
            }
            bench.apply(action);
        };
        say("read and marked (worker)", start.elapsed());
        let start = Instant::now();
        bench.apply(reply);
        say("made a tab (UI)", start.elapsed());
        let doc = bench.state.doc_by_path(&path).unwrap();
        let tab = bench.state.active_tab_id().unwrap();
        let start = Instant::now();
        bench.frame();
        say("first frame (UI)", start.elapsed());
        let start = Instant::now();
        bench.until_coloured(doc, wait);
        say("coloured", start.elapsed());

        let frames = |bench: &mut Bench, n: usize| (0..n).map(|_| { let t = bench.frame(); std::thread::sleep(wait); t.sync + t.pass + t.mesh }).max().unwrap();
        say("slowest of 300 frames (UI)", frames(&mut bench, 300));

        let lines = bench.state.docs[doc].len_lines();
        for (what, line) in [("middle", lines / 2), ("end", lines - 1), ("top", 0)] {
            let start = Instant::now();
            bench.apply(Action::GotoLine { tab, line });
            let applied = start.elapsed();
            bench.until_coloured(doc, wait);
            let coloured = start.elapsed();
            say(&format!("{what}: gone to (UI)"), applied);
            say(&format!("{what}: coloured"), coloured);
            say(&format!("{what}: slowest frame (UI)"), frames(&mut bench, 100));
        }
        bench.apply(Action::GotoLine { tab, line: lines - 1 });
        let start = Instant::now();
        let busy = settle(&mut bench);
        say(&format!("end: at rest, {:.0} ms of work", us(busy) / 1e3), start.elapsed());

        let text = bench.state.docs[doc].text.clone();
        let longer = {
            let tail = text.slice(text.len_chars().saturating_sub(1 << 20)..);
            // Read again from the disk, it shares nothing with what is open.
            let mut read = ropey::RopeBuilder::new();
            text.chunks().chain(tail.chunks()).for_each(|chunk| read.append(chunk));
            read.finish()
        };
        // As the worker sends it.
        let compared = Some(document::Compared::new(text, &longer));
        let start = Instant::now();
        bench.apply(Action::FileReloaded { path: path.clone(), text: longer, disk: Some(1), compared });
        say("reloaded with more at its end (UI)", start.elapsed());
        std::thread::sleep(RELEASED);
        settle(&mut bench);
        say("reloaded: at rest", Duration::ZERO);

        bench.apply(Action::GotoLine { tab, line: 0 });
        let mut slowest = Duration::ZERO;
        for _ in 0..200 {
            let start = Instant::now();
            bench.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) });
            bench.frame();
            slowest = slowest.max(start.elapsed());
        }
        say("slowest key at the top (UI)", slowest);

        let text = bench.state.docs[doc].text.clone();
        let separators = bench.state.settings().word_separators.clone();
        for (query, case, regex) in [("zzqqzzqq", false, false), ("zzqqzzqq", true, false), ("blogspot", false, false), ("é", false, false), ("e", false, false), (r"^zz.*\.org$", false, true)] {
            let search = Query { text: query.into(), how: Matching { case, regex, ..Default::default() }, within: None }.search(&separators).unwrap();
            let start = Instant::now();
            let found = search.every(&text, crate::workers::find::MAX, &|| true).len();
            say(&format!("find {query} case {case}: {found}"), start.elapsed());
            let start = Instant::now();
            let _ = search.previous(&text, text.len_chars());
            say(&format!("previous {query} from the end"), start.elapsed());
        }
        let start = Instant::now();
        bench.apply(Action::SelectAll { tab });
        bench.frame();
        say("all selected (UI)", start.elapsed());
        drop(text);
        bench.apply(Action::NewFile);
        let start = Instant::now();
        let index = bench.state.win().tabs.iter().position(|t| t.id == tab).unwrap();
        bench.state.win_mut().active_tab = Some(index);
        bench.state.docs[doc].history.mark_saved();
        bench.apply(Action::CloseTab(index));
        let closed = start.elapsed();
        say("closed (UI)", closed);
        assert!(bench.state.docs.get(doc).is_none(), "still open");
        std::thread::sleep(RELEASED);
        settle(&mut bench);
        say("closed: at rest", Duration::ZERO);
    }
}
