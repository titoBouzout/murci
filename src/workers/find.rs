//! Every match of a search in one document, off the UI thread.
//!
//! The rest of the editor is written so that nothing costs more than the rows
//! on screen. This is the one question that cannot be answered that way: "mark
//! every match in the minimap and down the scrollbar" is about the whole file
//! by definition, and there is no reading it off the visible window.
//!
//! So it is paid for the way the colours are — a snapshot handed to a worker,
//! an `Action` back, a `Derived` that says which text and which question the
//! answer was for. The UI thread scans a document for exactly one thing: the
//! *next* hit, which stops at the first one it finds (`Needle::next`). It never
//! reads a file to the end to draw a frame.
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
use crate::state::needle::Needle;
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
    pub query: String,
    pub case: bool,
    pub whole_word: bool,
    pub separators: String,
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
        let Request { view, version, text, query, case, whole_word, separators } = request;
        let needle = Needle::new(&query, case, whole_word, &separators);
        let at = needle.find_in(&text, 0, text.len_chars(), MAX);
        let matches = Matches {
            truncated: at.len() >= MAX,
            at,
            width: needle.width(),
            query,
            case,
            whole_word,
        };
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
        let needle = Needle::new("ab", false, false, " \n");
        let text = Rope::from_str(&"ab".repeat(MAX + 10));
        let at = needle.find_in(&text, 0, text.len_chars(), MAX);
        assert_eq!(at.len(), MAX);
        assert!(at.len() >= MAX, "which is what `truncated` is read from");

        // Under the cap it is exact, and `truncated` says so.
        let text = Rope::from_str("ab ab ab\n");
        let at = needle.find_in(&text, 0, text.len_chars(), MAX);
        assert_eq!(at, [0, 3, 6]);
        assert!(at.len() < MAX);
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
            query: "needle".into(),
            case: false,
            whole_word: false,
            separators: " \n".into(),
        });
        let action = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("no reply");
        let Action::Matched { version, matches, .. } = action else {
            panic!("not an answer about a search");
        };
        assert_eq!(version, 42, "the text it was about");
        assert_eq!(matches.at, [0, 7]);
        assert_eq!(matches.width, 6);
        assert!(!matches.truncated);
        assert!(
            matches.asks("needle", false, false),
            "and the question it was about"
        );
        assert!(!matches.asks("needl", false, false));
        assert!(!matches.asks("needle", true, false), "capitals are part of the question");
    }

    /// Capitals and whole words reach the worker and decide what it finds —
    /// the same two answers `Needle` is built with, carried across the thread.
    #[test]
    fn the_worker_is_asked_the_same_question_the_caret_is() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = spawn(tx);
        let ask = |case, whole_word| Request {
            view: TabId(1),
            version: 1,
            text: Rope::from_str("Foo food foo\n"),
            query: "foo".into(),
            case,
            whole_word,
            separators: " \n".into(),
        };
        let answer = |rx: &Receiver<Action>| match rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("no reply")
        {
            Action::Matched { matches, .. } => matches.at,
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
