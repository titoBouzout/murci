//! Every match of a search in one document, off the UI thread.
//!
//! The rest of the editor is written so that nothing costs more than the rows
//! on screen. This is the one question that cannot be answered that way: "mark
//! every match in the minimap and down the scrollbar" is about the whole file
//! by definition, and there is no reading it off the visible window.
//!
//! So it is paid for the way the colours are — a snapshot handed to a worker,
//! an `Action` back, a `Derived` that says which text and which question the
//! answer was for. The look the row does as a query is typed is asked here
//! too, ahead of the list: a query that matches nothing is a walk of the whole
//! file, and the UI thread never reads a file to the end to draw a frame.
//!
//! A rope snapshot is a refcount, not a copy — that is what makes handing the
//! whole document across cheap enough to do on a keystroke.
//!
//! One request per view is in flight at a time. The state layer holds that
//! flag (`Derived::inflight`) and the frame asks again when what is on screen
//! no longer matches the answer, so a query typed at speed leaves one job
//! running and one question outstanding rather than a queue of both.

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;

use crate::state::action::Action;
use crate::state::needle::Query;
use crate::state::tab::{Matches, TabId};

/// Matches found before the search gives up on a document.
///
/// Not a limit on the search — it is a limit on the *list*, which is a `Vec`
/// of offsets in memory and a mark in a strip a few hundred pixels tall. Past
/// a hundred thousand hits every pixel of that strip is already marked, the
/// count is no longer a number anybody reads, and the honest thing to say is
/// "at least this many", which is what `truncated` says.
pub const MAX: usize = 100_000;

pub struct Request {
    pub view: TabId,
    /// The document version this text is — carried back so a reply about text
    /// that has since been typed over is dropped rather than drawn.
    pub version: u64,
    pub text: Rope,
    pub query: Query,
    pub separators: String,
    /// Where the row's look starts, when it is waiting for the first match from
    /// there: answered (`Action::Sought`) before the list, which costs the file.
    pub from: Option<usize>,
}

pub struct FindHandle {
    tx: Sender<Request>,
}

impl FindHandle {
    pub fn matches(&self, request: Request) {
        let _ = self.tx.send(request);
    }
}

pub fn spawn(actions: Sender<Action>) -> FindHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("find-worker".into())
        .spawn(move || run(rx, actions))
        .expect("spawn find worker");
    FindHandle { tx }
}

fn run(rx: Receiver<Request>, actions: Sender<Action>) {
    while let Ok(request) = rx.recv() {
        let Request { view, version, text, query, separators, from } = request;
        // A pattern that does not compile finds nothing; the row says why.
        let pattern = query.pattern(&separators).ok();
        if let Some(from) = from {
            let hit = pattern.as_ref().and_then(|pattern| pattern.next(&text, from.min(text.len_chars())));
            if actions.send(Action::Sought { view, version, query: query.clone(), from, hit }).is_err() {
                break;
            }
        }
        let at = pattern
            .map(|pattern| pattern.find_in(&text, 0, text.len_chars(), MAX))
            .unwrap_or_default();
        let matches = Matches { truncated: at.len() >= MAX, at, query, separators };
        if actions.send(Action::Matched { view, version, matches }).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tab::TabId;

    /// The list stops at `MAX`, and says so.
    ///
    /// Not a limit on the *search* — it is a limit on the list, which is a
    /// `Vec` of offsets in memory and a mark in a strip a few hundred pixels
    /// tall. Past a hundred thousand hits every pixel of that strip is already
    /// marked and the count is no longer a number anybody reads, so the honest
    /// thing to say is "at least this many". Nothing else in the editor caps
    /// this, so a document of one repeated character is what the cap is for.
    #[test]
    fn the_list_stops_and_says_that_it_did() {
        let pattern = query("ab", false, false, false).pattern(" \n").unwrap();
        let text = Rope::from_str(&"ab".repeat(MAX + 10));
        let at = pattern.find_in(&text, 0, text.len_chars(), MAX);
        assert_eq!(at.len(), MAX);

        // Under the cap it is exact.
        let text = Rope::from_str("ab ab ab\n");
        let at = pattern.find_in(&text, 0, text.len_chars(), MAX);
        assert_eq!(at, [(0, 2), (3, 5), (6, 8)]);
    }

    fn query(text: &str, case: bool, whole_word: bool, regex: bool) -> Query {
        Query { text: text.into(), case, whole_word, regex }
    }

    /// A pattern's matches are as wide as what they matched, and one that does
    /// not compile finds nothing rather than taking the worker down.
    #[test]
    fn a_pattern_finds_matches_of_its_own_width() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        for (asked, expected) in [
            (query(r"fo+", true, false, true), vec![(0, 2), (4, 8)]),
            (query("(", true, false, true), vec![]),
        ] {
            handle.matches(Request {
                view: TabId(1),
                version: 1,
                text: Rope::from_str("fo, fooo\n"),
                query: asked,
                separators: " \n".into(),
                from: None,
            });
            let Action::Matched { matches, .. } = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("no reply")
            else {
                panic!("not an answer about a search");
            };
            assert_eq!(matches.at, expected);
        }
    }

    /// A reply is about a document version and a question, and carries both
    /// back so a stale one can be dropped rather than drawn.
    ///
    /// The worker is the only thing that reads a whole document, so what it
    /// hands over has to be self-describing: by the time it lands the text may
    /// have been typed over and the query may have moved on.
    #[test]
    fn an_answer_says_what_it_is_an_answer_to() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        handle.matches(Request {
            view: TabId(1),
            version: 42,
            text: Rope::from_str("needle needle\n"),
            query: query("needle", false, false, false),
            separators: " \n".into(),
            from: None,
        });
        let action = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("no reply");
        let Action::Matched { version, matches, .. } = action else {
            panic!("not an answer about a search");
        };
        assert_eq!(version, 42, "the text it was about");
        assert_eq!(matches.at, [(0, 6), (7, 13)]);
        assert!(!matches.truncated);
        assert!(matches.asks(&query("needle", false, false, false), " \n"), "and the question it was about");
        assert!(!matches.asks(&query("needl", false, false, false), " \n"));
        assert!(!matches.asks(&query("needle", true, false, false), " \n"), "capitals are part of the question");
        assert!(!matches.asks(&query("needle", false, false, true), " \n"), "and so is being a pattern");
    }

    /// Capitals and whole words reach the worker and decide what it finds —
    /// the same answers a `Pattern` is built with, carried across the thread.
    #[test]
    fn the_worker_is_asked_the_same_question_the_caret_is() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        let ask = |case, whole_word| Request {
            view: TabId(1),
            version: 1,
            text: Rope::from_str("Foo food foo\n"),
            query: query("foo", case, whole_word, false),
            separators: " \n".into(),
            from: None,
        };
        let answer = |rx: &Receiver<Action>| match rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("no reply")
        {
            Action::Matched { matches, .. } => matches.at.into_iter().map(|(start, _)| start).collect::<Vec<_>>(),
            _ => panic!("not an answer about a search"),
        };

        handle.matches(ask(false, false));
        assert_eq!(answer(&rx), [0, 4, 9]);
        handle.matches(ask(true, false));
        assert_eq!(answer(&rx), [4, 9], "`Foo` is not `foo`");
        handle.matches(ask(false, true));
        assert_eq!(answer(&rx), [0, 9], "`food` is not the word `foo`");
    }
}
