use super::*;

/// One file with a match on every other line, its results open beside it, and
/// a caret in each: what arriving, typing, undoing and resting cost.
#[test]
#[ignore = "a measurement, not an assertion: make bench-linked"]
fn what_linked_results_cost() {
    for n in [1000usize, 4000, 16000] {
        let mut bench = Bench::new();
        let text: String = (0..n).map(|i| format!("let needle{i} = {i};\nother line\n")).collect();
        let (doc, tab) = bench.open("linked.rs", Rope::from_str(&text));
        let path = bench.state.docs[doc].path.clone().unwrap();

        bench.apply(Action::StartSearch { scopes: vec![path.parent().unwrap().to_path_buf()] });
        let view = bench.state.active_tab_id().unwrap();
        bench.apply(Action::SetShelfQuery { view, text: "needle".into() });
        bench.state.run_find_in_files(view, &bench.workers);
        let generation = bench.state.shelves[&view].find().unwrap().generation;
        let hits = found::FileHits {
            path,
            lines: (0..n)
                .map(|i| found::Line { line: 2 * i, text: format!("let needle{i} = {i};"), col: Some(4) })
                .collect(),
            matches: n,
        };
        let start = Instant::now();
        bench.apply(Action::SearchResults { generation, files: vec![hits], done: true, left_out: Default::default() });
        let arrive = start.elapsed();

        let results = bench.state.views[&view].doc;
        let rope = bench.state.docs[results].text.clone();
        assert!(rope.len_lines() > 2 * n, "the results are not in");
        // Past the header, an excerpt every other line.
        let carets = (0..n).map(|i| Caret { primary: false, ..Caret::at(rope.line_to_char(3 + 2 * i)) }).collect();
        bench.state.views.get_mut(&view).unwrap().set_carets(carets);
        let start = Instant::now();
        bench.apply(Action::Edit { tab: view, op: EditOp::Insert("x".into()) });
        let typed = start.elapsed();

        const RESTING: u32 = 10;
        let start = Instant::now();
        for _ in 0..RESTING {
            bench.apply(Action::Error("x".into()));
        }
        let resting = start.elapsed() / RESTING;

        let start = Instant::now();
        bench.apply(Action::Undo { tab: view });
        let undone = start.elapsed();

        bench.state.views.get_mut(&view).unwrap().collapse();
        let in_the_file = a_key(&mut bench, tab);
        let (_, alone) = bench.open("alone.rs", Rope::from_str(&text));
        let in_a_copy = a_key(&mut bench, alone);
        println!(
            "{n:>6} excerpts: arrive {:.0} us, type at each {:.0} us, undo {:.0} us, an action with carets resting {:.1} us, a key in the file {:.1} us, in a file without results {:.1} us",
            us(arrive),
            us(typed),
            us(undone),
            us(resting),
            us(in_the_file),
            us(in_a_copy)
        );
    }
}

/// A key typed in the middle of the text, on average.
fn a_key(bench: &mut Bench, tab: TabId) -> Duration {
    const KEYS: u32 = 100;
    let middle = bench.state.docs[bench.state.views[&tab].doc].len_chars() / 2;
    bench.state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(middle)]);
    let start = Instant::now();
    for _ in 0..KEYS {
        bench.apply(Action::Edit { tab, op: EditOp::Insert("y".into()) });
    }
    start.elapsed() / KEYS
}
