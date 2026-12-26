use super::*;

/// Line endings changed on every so many lines: `Document::apply_edits` in one
/// pass, against `apply_edit` for each.
#[test]
#[ignore = "a measurement, not an assertion: make bench-edits"]
fn what_many_edits_cost() {
    for (lines, every) in [(64_000usize, 1usize), (64_000, 8), (64_000, 64), (64_000, 512), (2_000, 1), (2_000, 16)] {
        let source: String = (0..lines).map(|n| format!("    let x{n} = call(a, b, {n});\n")).collect();
        let before = Rope::from_str(&source);
        let edits: Vec<Edit> = (0..lines)
            .rev()
            .step_by(every)
            .map(|line| Edit { start: before.line_to_char(line + 1) - 1, removed: "\n".into(), inserted: "\r\n".into() })
            .collect();
        let fastest = |edit: &dyn Fn(&mut Document)| {
            (0..5)
                .map(|_| {
                    let mut doc = Document::new(None, before.clone());
                    // As with a server listening, which is told of each change.
                    doc.lsp_open = true;
                    let start = Instant::now();
                    edit(&mut doc);
                    start.elapsed()
                })
                .min()
                .map_or(0.0, us)
        };
        let each = fastest(&|doc| edits.iter().for_each(|edit| doc.apply_edit(edit)));
        let together = fastest(&|doc| doc.apply_edits(&edits));
        println!(
            "{:>5} KB, {:>5} edits: one at a time {each:>8.0} us, together {together:>8.0} us",
            source.len() / 1024,
            edits.len()
        );
    }

    // And a word found and replaced everywhere, from the button to the text.
    let mut bench = Bench::new();
    let (doc, view) = bench.open("replaced.rs", Rope::from_str(&"let x = foo(a, b);\n".repeat(100_000)));
    bench.apply(Action::FindInFile { view, pick: false });
    bench.apply(Action::SetShelfQuery { view, text: "foo".into() });
    for with in ["barn", "foo"] {
        bench.apply(Action::SetShelfReplacement { view, text: with.into() });
        let start = Instant::now();
        bench.apply(Action::ReplaceAll { view });
        println!("replacing all: {:>8.0} us, {}", us(start.elapsed()), bench.state.win().status);
        bench.apply(Action::SetShelfQuery { view, text: with.into() });
    }
    assert_eq!(bench.state.docs[doc].text.len_lines(), 100_001);
}
