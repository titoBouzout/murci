use super::*;

/// Every file of a tree's results opened to be edited, as Replace All does,
/// then the tab closed.
#[test]
#[ignore = "a measurement, not an assertion: make bench-linked"]
fn what_linked_results_cost_by_files() {
    for n in [500usize, 1000, 2000, 4000] {
        let mut bench = Bench::new();
        let folder = crate::testing::temp_path("many");
        bench.apply(Action::StartSearch { scopes: vec![folder.clone()] });
        let view = bench.state.active_tab_id().unwrap();
        bench.apply(Action::SetShelfQuery { view, text: "needle".into() });
        bench.state.run_find_in_files(view, &bench.workers);
        let generation = bench.state.shelves[&view].find().unwrap().generation;
        let paths: Vec<PathBuf> = (0..n).map(|i| folder.join(format!("{i}.txt"))).collect();
        let files = paths
            .iter()
            .map(|path| found::FileHits {
                path: path.clone(),
                lines: vec![found::Line { line: 0, text: "a needle".into(), col: Some(2) }],
                matches: 1,
            })
            .collect();
        bench.apply(Action::SearchResults { generation, files, done: true, left_out: Default::default() });
        bench.state.linking.extend(paths.iter().cloned());

        let start = Instant::now();
        for path in &paths {
            bench.apply(Action::FileLoaded { path: path.clone(), text: Rope::from_str("a needle\n"), disk: Some(0) });
        }
        bench.state.sync_doc_watches(&bench.workers);
        let opened = start.elapsed();
        assert_eq!(bench.state.docs.len(), n + 1, "a file was not opened");
        let start = Instant::now();
        let index = bench.state.win().active_tab.unwrap();
        bench.state.close_tab(index, &bench.workers);
        println!("{n:>6} files: open {:.0} us each, close {:.0} us each", us(opened) / n as f64, us(start.elapsed()) / n as f64);
    }
}
