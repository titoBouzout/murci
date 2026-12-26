use super::*;

fn report(what: &str, frames: &[Took]) {
    let part = |of: fn(&Took) -> Duration| {
        let at = |percent| percentile(frames.iter().map(of), percent);
        format!("{:>6.0} us (p95 {:>6.0})", at(50), at(95))
    };
    println!(
        "  {what:<8} sync {}, pass {}, mesh {}, {} frames",
        part(|f| f.sync),
        part(|f| f.pass),
        part(|f| f.mesh),
        frames.len()
    );
}

/// A row a frame, from the top of the file.
fn scroll(bench: &mut Bench, tab: TabId) -> Vec<Took> {
    bench.apply(Action::ScrollTo { tab, y: 0.0, x: 0.0, follow: false });
    (0..600)
        .map(|_| {
            bench.apply(Action::Scroll { tab, dx: 0.0, dy: 1.0 });
            bench.frame()
        })
        .collect()
}

/// What a frame of the editor costs on the UI thread: egui's pass plus the
/// tessellation the backend runs after it, over a coloured screen of Rust.
#[test]
#[ignore = "a measurement, not an assertion: make bench-frame"]
fn what_a_frame_costs() {
    let mut bench = Bench::new();
    let (doc, tab) = bench.open("frame.rs", Rope::from_str(&std::fs::read_to_string("src/tabs/editor.rs").unwrap()));

    for (what, wrap, minimap) in [("plain", false, true), ("wrapped", true, true), ("no minimap", false, false)] {
        let prefs = &mut bench.state.views.get_mut(&tab).unwrap().prefs;
        prefs.word_wrap = Some(wrap);
        prefs.minimap = Some(minimap);
        bench.until_coloured(doc, Duration::from_millis(5));

        // Nothing changes but the clock: the caret's blink and a hover's wait.
        let idle: Vec<_> = (0..300).map(|_| bench.frame()).collect();
        println!("{what}: {} rows, {} vertices", bench.state.views[&tab].rows, idle[0].vertices);
        report("idle", &idle);

        // Twice: the first pass asks for colours as it goes, the second is measured.
        scroll(&mut bench, tab);
        report("scroll", &scroll(&mut bench, tab));

        let typed: Vec<_> = (0..300)
            .map(|i| {
                let text = if i % 10 == 9 { "\n" } else { "x" };
                let start = Instant::now();
                bench.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) });
                let edit = start.elapsed();
                let frame = bench.frame();
                Took { sync: frame.sync + edit, ..frame }
            })
            .collect();
        report("type", &typed);
    }

    // A quote is the dear one: it recolours all that follows.
    let lags: Vec<_> = (0..50)
        .map(|i| {
            let start = Instant::now();
            bench.apply(Action::Edit { tab, op: EditOp::Insert(if i % 2 == 0 { "\"" } else { "y" }.into()) });
            bench.until_coloured(doc, Duration::from_micros(100));
            start.elapsed()
        })
        .collect();
    let at = |percent| percentile(lags.iter().copied(), percent);
    println!("a key to its colours: {:.0} us (p90 {:.0})", at(50), at(90));
}

/// The same over a file that is one enormous line, as a bundled script is.
#[test]
#[ignore = "a measurement, not an assertion: make bench-frame"]
fn what_a_frame_costs_on_one_line() {
    let mut bench = Bench::new();
    let (doc, tab) = bench.open("one-line.json", Rope::from_str(&"{\"pear\": [1, 2.5, \"ripe\"]}, ".repeat(100_000)));
    for (what, wrap) in [("plain", false), ("wrapped", true)] {
        bench.state.views.get_mut(&tab).unwrap().prefs.word_wrap = Some(wrap);
        let first = bench.frame();
        println!("one line, {what}: the first frame {:.0} us", us(first.sync + first.pass));
        let idle: Vec<_> = (0..20).map(|_| bench.frame()).collect();
        report("idle", &idle);
        let middle = bench.state.docs[doc].len_chars() / 2;
        bench.apply(Action::PlaceCursor { tab, pos: middle, extend: false });
        let typed: Vec<_> = (0..10)
            .map(|_| {
                let start = Instant::now();
                bench.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) });
                let edit = start.elapsed();
                let frame = bench.frame();
                Took { sync: frame.sync + edit, ..frame }
            })
            .collect();
        report("type", &typed);
    }
}
