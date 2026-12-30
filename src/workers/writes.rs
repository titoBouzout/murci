//! The files of answers, written one after another by one thread: two writes of
//! one file keep their order, and of several waiting only the last is made.

use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};

use crate::state::action::Action;
use crate::state::progress::{Reporter, Work};

type Write = Box<dyn FnOnce(&Sender<Action>, &mut Reporter) + Send>;

enum Message {
    /// `file` is what is written whole, so that a later one is enough.
    Write { file: Option<String>, write: Write, task: Box<Reporter> },
    Flush(Sender<()>),
}

#[derive(Clone)]
pub struct WritesHandle {
    tx: Sender<Message>,
    actions: Sender<Action>,
}

impl WritesHandle {
    /// Write `file`, after what was asked before and in place of what of it is
    /// still waiting. `write` holds what is written.
    pub fn write(&self, file: impl Into<String>, write: impl FnOnce(&Sender<Action>, &mut Reporter) + Send + 'static) {
        self.send("Saving the settings", Some(file.into()), Box::new(write));
    }

    /// Change what a file holds, after what was asked before. All of these are made.
    pub fn change(&self, what: &str, change: impl FnOnce(&Sender<Action>, &mut Reporter) + Send + 'static) {
        self.send(what, None, Box::new(change));
    }

    fn send(&self, what: &str, file: Option<String>, write: Write) {
        let task = Box::new(Work::new(what).passing().start(&self.actions));
        // The thread ends with the last of these handles, so it is there.
        let _ = self.tx.send(Message::Write { file, write, task });
    }

    /// Wait until all that was asked for is written, or `patience` is over.
    pub fn flush(&self, patience: Duration) -> bool {
        let (done, is_done) = crossbeam_channel::bounded(1);
        self.tx.send(Message::Flush(done)).is_ok() && is_done.recv_timeout(patience).is_ok()
    }
}

pub fn spawn(actions: Sender<Action>) -> WritesHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    let to = actions.clone();
    crate::workers::start("writes", move || work(&rx, &to));
    WritesHandle { tx, actions }
}

fn work(rx: &Receiver<Message>, actions: &Sender<Action>) {
    while let Ok(first) = rx.recv() {
        let mut waiting: Vec<(Option<String>, Write, Box<Reporter>)> = Vec::new();
        let mut asking = Vec::new();
        for message in std::iter::once(first).chain(rx.try_iter()) {
            match message {
                Message::Write { file, write, task } => {
                    waiting.retain(|(of, ..)| of.is_none() || *of != file);
                    waiting.push((file, write, task));
                }
                Message::Flush(done) => asking.push(done),
            }
        }
        for (_, write, mut task) in waiting {
            write(actions, &mut task);
        }
        for done in asking {
            // It may have stopped waiting.
            let _ = done.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// Two words ignored one after the other are both in the file, however slow
    /// the first of the writes was.
    #[test]
    fn a_file_ends_as_it_was_last_asked_to_be() {
        let (actions, _heard) = crossbeam_channel::unbounded();
        let writes = spawn(actions);
        let made = Arc::new(Mutex::new(Vec::new()));
        let (started, has_started) = crossbeam_channel::bounded(1);
        let (go, may_go) = crossbeam_channel::bounded::<()>(1);
        let slow = made.clone();
        writes.write("words", move |_, _| {
            started.send(()).unwrap();
            may_go.recv().unwrap();
            slow.lock().unwrap().push(("words", 1));
        });
        has_started.recv().unwrap();
        for (file, version) in [("words", 2), ("theme", 1), ("words", 3)] {
            let made = made.clone();
            writes.write(file, move |_, _| made.lock().unwrap().push((file, version)));
        }
        assert!(!writes.flush(Duration::from_millis(1)), "the first is still being written");
        go.send(()).unwrap();
        assert!(writes.flush(Duration::from_secs(10)));
        assert_eq!(*made.lock().unwrap(), [("words", 1), ("theme", 1), ("words", 3)]);
    }
}
