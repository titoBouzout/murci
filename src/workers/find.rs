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
//! The state layer keeps what it asked last (`shelf::Buffer::asked`) and asks
//! again when the question or the text has moved on. The job for the one before
//! is then given up part way, so a query typed at speed waits for one walk of
//! the file and not for one a letter.

use std::cell::RefCell;
use std::collections::VecDeque;

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;

use crate::state::action::Action;
use crate::state::progress::Work;
use crate::state::shelf::Asked;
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
    pub text: Rope,
    /// The question. Carried back with the answer, so that one about text typed
    /// over since, or a query typed past, is dropped rather than drawn. A look
    /// (`from`) is answered (`Action::Sought`) before the list, which costs the
    /// file.
    pub asked: Asked,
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

/// What is waiting to be looked for.
struct Waiting {
    rx: Receiver<Request>,
    taken: RefCell<VecDeque<Request>>,
}

impl Waiting {
    /// The next question nothing newer has taken the place of.
    fn next(&self) -> Option<Request> {
        loop {
            let first = self.taken.borrow_mut().pop_front();
            let request = match first {
                Some(request) => request,
                None => self.rx.recv().ok()?,
            };
            if !self.superseded(request.view) {
                return Some(request);
            }
        }
    }

    /// Whether this view has asked something else since.
    fn superseded(&self, view: TabId) -> bool {
        let mut taken = self.taken.borrow_mut();
        taken.extend(self.rx.try_iter());
        taken.iter().any(|request| request.view == view)
    }
}

fn run(rx: Receiver<Request>, actions: Sender<Action>) {
    let waiting = Waiting { rx, taken: RefCell::default() };
    while let Some(Request { view, text, asked: Asked { version, query, separators, from } }) = waiting.next() {
        let task = RefCell::new(Work::new("Finding matches").passing().once_slow(&actions));
        let go = || {
            task.borrow_mut().advance(0, String::new);
            !waiting.superseded(view)
        };
        // A pattern that does not compile finds nothing; the row says why.
        let search = query.search(&separators).ok();
        if let Some(from) = from {
            let hit = search.as_ref().and_then(|search| search.next(&text, from.min(text.len_chars()), &go));
            if !go() {
                continue;
            }
            if actions.send(Action::Sought { view, version, query: query.clone(), from, hit }).is_err() {
                break;
            }
        }
        let at = search.map(|search| search.every(&text, MAX, &go)).unwrap_or_default();
        if !go() {
            continue;
        }
        let matches = Matches { truncated: at.len() >= MAX, at, query, separators };
        if actions.send(Action::Matched { view, version, matches }).is_err() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::needle::{Matching, Query};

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
        Query { text: text.into(), how: Matching { case, whole_word, regex, ..Default::default() }, within: None }
    }

    fn request(view: u64, version: u64, text: &str, query: Query) -> Request {
        let asked = Asked { version, query, separators: " \n".into(), from: None };
        Request { view: TabId(view), text: Rope::from_str(text), asked }
    }

    /// A view that asks something else is not answered about what it asked
    /// before, however far that had got; another view still is.
    #[test]
    fn a_question_typed_past_is_given_up() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (ask, asked) = crossbeam_channel::unbounded();
        let long = "needle\n".repeat(50_000);
        for (view, version, text) in [(1, 1, "needle"), (2, 2, "needle"), (1, 3, "need"), (1, 4, "ne")] {
            ask.send(request(view, version, &long, query(text, false, false, false))).unwrap();
        }
        drop(ask);
        run(asked, tx);
        let answered: Vec<u64> = rx
            .try_iter()
            .map(|action| match action {
                Action::Matched { version, .. } => version,
                _ => panic!("not an answer about a search"),
            })
            .collect();
        assert_eq!(answered, [2, 4]);

        // Given up part way, too.
        let (ask, asked) = crossbeam_channel::unbounded();
        let waiting = Waiting { rx: asked, taken: RefCell::default() };
        ask.send(request(1, 1, &long, query("needle", false, false, false))).unwrap();
        let first = waiting.next().unwrap();
        let pieces = std::cell::Cell::new(0);
        let found = first.asked.query.search(" \n").unwrap().every(&first.text, MAX, &|| {
            pieces.set(pieces.get() + 1);
            if pieces.get() == 5 {
                ask.send(request(1, 2, "", query("x", false, false, false))).unwrap();
            }
            !waiting.superseded(first.view)
        });
        assert!(found.len() < 50_000);
        assert_eq!(waiting.next().unwrap().asked.version, 2);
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
            handle.matches(request(1, 1, "fo, fooo\n", asked));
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
        handle.matches(request(1, 42, "needle needle\n", query("needle", false, false, false)));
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
        let ask = |case, whole_word| request(1, 1, "Foo food foo\n", query("foo", case, whole_word, false));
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
