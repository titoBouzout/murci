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
