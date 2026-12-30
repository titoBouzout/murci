//! What is asked of a big text, or of many carets, costs what is looked at and
//! comes out the same.

use super::*;

fn with_text(text: &str) -> (AppState, Workers, crossbeam_channel::Receiver<Action>, TabId) {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
    state.open_doc_tab(doc);
    let tab = state.active_tab_id().unwrap();
    (state, w, rx, tab)
}

/// The same places are gone to in a text looked through off the thread, which
/// moves nothing until it answers, nor when the caret is elsewhere by then.
#[test]
fn a_big_text_is_looked_through_by_a_thread() {
    let head = "pear fig pear\n";
    for filler in ["plum\n".repeat(4), "plum\n".repeat(1 << 20)] {
        let (mut state, w, rx, tab) = with_text(&format!("{head}{filler}pear"));
        let last = head.len() + filler.len();
        let is_big = filler.len() > 1000;
        let ranges = |state: &AppState| state.views[&tab].carets().iter().map(Caret::range).collect::<Vec<_>>();
        let then = |state: &mut AppState, action: Action, wanted: &[(usize, usize)]| {
            let was = ranges(state);
            state.apply(action, &w);
            if is_big {
                assert_eq!(ranges(state), was, "it waited");
            }
            until(state, &w, &rx, "the carets", |state| ranges(state) == wanted);
        };
        let next = |mode| Action::SelectOccurrence { tab, mode };
        then(&mut state, next(Occurrence::Next), &[(0, 4)]);
        then(&mut state, next(Occurrence::Previous), &[(0, 4), (last, last + 4)]);
        then(&mut state, next(Occurrence::All), &[(0, 4), (9, 13), (last, last + 4)]);
        state.apply(Action::PlaceCursor { tab, pos: 11, extend: false }, &w);
        then(&mut state, Action::FindStep { view: tab, forward: true }, &[(last, last + 4)]);
        then(&mut state, Action::FindStep { view: tab, forward: false }, &[(9, 13)]);
        state.find_in_view(tab, "FIG", &w);
        until(&mut state, &w, &rx, "the text", |state| ranges(state) == [(5, 8)]);

        // Late: the caret went elsewhere meanwhile.
        let was = state.views[&tab].carets().to_vec();
        let version = state.docs[state.views[&tab].doc].version;
        state.apply(Action::PlaceCursor { tab, pos: 1, extend: false }, &w);
        let found = Ok(file_search::Landing::Step(vec![Caret::at(7)]));
        state.apply(Action::CaretsFound { view: tab, version, was, found }, &w);
        assert_eq!(ranges(&state), [(1, 1)]);
    }
}

/// A run too long to be a word is none to what asks every frame, and all of it
/// to who asks once.
#[test]
fn a_run_without_an_end_is_no_word_for_a_frame() {
    let (mut state, w, _rx, tab) = with_text(&format!("fig {}", "x".repeat(3 * WORD_REACH)));
    assert_eq!(state.caret_word(tab), Some((0, 3)));
    state.apply(Action::PlaceCursor { tab, pos: 10, extend: false }, &w);
    assert_eq!(state.caret_word(tab), None);
    state.apply(Action::SelectWord { tab, pos: Some(10), add: false }, &w);
    assert_eq!(state.views[&tab].primary().range(), (4, 4 + 3 * WORD_REACH));
}

/// Every pair with a caret in it is renamed, however many there are.
#[test]
fn many_tags_are_renamed_at_once() {
    let pairs = 300;
    let (mut state, w, _rx, tab) = with_text(&"<a><b></b></a>\n".repeat(pairs));
    let carets = |at: usize| (0..pairs).map(|pair| Caret { primary: pair == 0, ..Caret::at(pair * 15 + at) }).collect::<Vec<_>>();
    // In each second name, which is after the first of the pair around it.
    state.views.get_mut(&tab).unwrap().set_carets(carets(9));
    for typed in ["c", "d"] {
        state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
    }
    let text = state.docs[state.views[&tab].doc].text.to_string();
    assert_eq!(text, "<a><bcd></bcd></a>\n".repeat(pairs));
    assert_eq!(state.views[&tab].carets().len(), pairs);
}

/// What a job says, a line at a time, is one stretch of plain text.
#[test]
fn a_long_output_is_one_stretch() {
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    let job = shelf::Job::Syntaxes;
    let told = Segment { start_line: 0, end_line: 1, language: Language::Markdown, ..Default::default() };
    let document = Document::composed("Doing it".into(), Rope::from_str("# Doing it\n"), Language::Markdown, vec![told]);
    let shelf = state.syntaxes_shelf(None);
    state.open_job_tab(document, shelf, &w);
    for line in 0..50 {
        state.append_to_job(job, &format!("line {line}"), &w);
    }
    let doc = &state.docs[state.views[&state.job_view(job).unwrap()].doc];
    assert!(doc.segments.len() <= 2, "{}", doc.segments.len());
    assert_eq!(doc.segments.last().map(|last| last.end_line), Some(doc.len_lines()));
}
