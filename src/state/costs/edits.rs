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

/// One key at many carets: what it costs must follow the carets, and not the
/// line they are in nor what each of them could be matched with.
#[test]
#[ignore = "a measurement, not an assertion: make bench-edits"]
fn what_many_carets_cost() {
    let mut bench = Bench::new();
    let texts = [
        ("tags that close", "page.html", "<div class=\"a\"><p>one</p></div>\n".repeat(4_000), "div class", EditOp::Insert("x".into())),
        ("tags that do not", "open.html", "<li class=\"a\">one\n".repeat(4_000), "li class", EditOp::Insert("x".into())),
        ("Enter in one line", "one.json", "{\"pear\": [1, 2]}, ".repeat(20_000), "}, ", EditOp::Newline),
    ];
    for (what, name, text, at, op) in texts {
        let places: Vec<usize> = text.match_indices(at).map(|(at, _)| at + 1).collect();
        let (doc, tab) = bench.open(name, Rope::from_str(&text));
        let colors = (0..4_000).map(|n| document::Tint { start: n * 4, end: n * 4 + 2, rgba: [0; 4] }).collect();
        bench.state.docs[doc].tints = colors;
        for count in [1, 500, 4_000] {
            let carets = places.iter().take(count).enumerate().map(|(n, at)| Caret { primary: n == 0, ..Caret::at(*at) }).collect();
            bench.state.views.get_mut(&tab).unwrap().set_carets(carets);
            let start = Instant::now();
            bench.apply(Action::Edit { tab, op: op.clone() });
            let edit = start.elapsed();
            println!("{what:<18} {count:>5} carets: {:>9.0} us, and the frame {:>7.0} us", us(edit), us(bench.frame().pass));
            bench.apply(Action::Undo { tab });
        }
    }
}

/// Each key that edits, at some thousand carets in one long line.
#[test]
#[ignore = "a measurement, not an assertion: make bench-edits"]
fn what_each_key_costs_in_one_line() {
    let mut bench = Bench::new();
    let text = "{\"pear\": [1, 2]}, ".repeat(20_000);
    let places: Vec<usize> = text.match_indices("}, ").map(|(at, _)| at + 2).take(2_000).collect();
    let (_, tab) = bench.open("one.json", Rope::from_str(&text));
    let ops = [
        EditOp::Insert("x".into()),
        EditOp::Insert("(".into()),
        EditOp::Insert("}".into()),
        EditOp::Backspace,
        EditOp::Delete,
        EditOp::DeleteWord { forward: false, part: false },
        EditOp::Indent,
        EditOp::Newline,
        EditOp::Paste("a\nb".into()),
        EditOp::PasteIndented("a\nb".into()),
        EditOp::DeleteToLine { end: true },
        EditOp::Outdent,
        EditOp::ToggleBlockComment,
        EditOp::SwapQuotes,
        EditOp::Transpose(Transpose::Chars),
        EditOp::WrapInTag("p".into()),
        EditOp::CloseTag,
    ];
    for op in ops {
        let carets = places.iter().enumerate().map(|(n, at)| Caret { primary: n == 0, ..Caret::at(*at) }).collect();
        bench.state.views.get_mut(&tab).unwrap().set_carets(carets);
        let start = Instant::now();
        bench.apply(Action::Edit { tab, op: op.clone() });
        println!("{:<24} {:>9.0} us", format!("{op:?}").chars().take(24).collect::<String>(), us(start.elapsed()));
        bench.apply(Action::Undo { tab });
    }
}
