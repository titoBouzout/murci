//! Undo and redo, kept across a restart.
//!
//! Closing the editor threw away every step you could have taken back. The
//! text came back — `session.json` carries the tabs and the unsaved buffers —
//! but the way you got to it did not, so the first Ctrl+Z of the morning did
//! nothing. This is the rest of it: the transactions themselves, per file.
//!
//! **It is a cache, and it is written as one**, like [`super::places`]: a flat
//! binary block, bounded twice, and losing it costs the user nothing they can
//! name. It is *never* where text lives — an unsaved buffer is in
//! `session.json`, and this only says how it got that way.
//!
//! The rules it lives by:
//!
//! - **The files that are open, and the ones that were.** A history no longer
//!   dies with the last view of its file: closing a tab files it here under
//!   its path, so opening that file again — in this run or the next one —
//!   gets it back. Bounded where the entries are made, at [`MAX_DOCS`] of
//!   them, and what is dropped is whatever has been wanted least recently.
//! - **Nothing is read at startup.** The first undo in a tab whose stack is
//!   empty is what asks for this file, on the fs worker, once for the whole
//!   program. A session where nobody presses Ctrl+Z never opens it, and a
//!   session where nobody edits anything never rewrites it either.
//! - **Newest first, twice bounded.** [`MAX_BYTES`] for the file and
//!   [`MAX_DOC_BYTES`] for one document, and what is dropped is always the
//!   *oldest* end of a stack — undo is walked from the top, so the top is what
//!   has to survive. A stack whose newest transaction alone is over the
//!   ceiling keeps nothing: the steps have to be contiguous or they are not a
//!   history, they are a list of splices at offsets nothing agrees with.
//! - **Numbers are varints.** The payload is overwhelmingly small integers —
//!   offsets, lengths, caret positions — and one keystroke's transaction is
//!   about a dozen bytes this way against sixty in fixed fields. That is five
//!   times the history inside the same ceiling, which is the whole reason to
//!   bother.
//! - **Truncation is survivable.** Entries are read until the bytes run out
//!   and whatever was whole is kept.
//!
//! ## The stamp, which is what makes it safe
//!
//! A transaction is a splice at an absolute offset. Replaying one into text
//! that is not the text it was recorded against writes rubbish into the middle
//! of a file — and undo is the one command people press without looking. So an
//! entry carries a [`Stamp`] of the text it belongs to, and is thrown away
//! whole unless it still matches:
//!
//! - `chars`, the length of the buffer it was recorded against;
//! - `dirty`, whether that buffer was the file or something newer;
//! - `mark`, the text the buffer and its file last agreed on, when the buffer
//!   *was* the file.
//!
//! The mark is `workers::fs::mark` — the hash of the bytes, taken by the
//! worker that read or wrote them, which every document already carries as
//! `Document::disk`. So it is exact where a size and a timestamp are a
//! heuristic, and it costs nothing at all: not a `stat` per entry on the way
//! in, not a byte read on the way back, not a walk of anything. The file a
//! history belongs to is opened before its history is wanted, and opening it
//! is where the hash comes from.
//!
//! It fails *closed*. A file touched by anything — a checkout, a formatter,
//! another editor — comes back with a different mark and loses its history
//! rather than mis-replaying it, and so does a build of the editor whose
//! hasher answers differently. Losing a history is a keystroke that does
//! nothing; the other way is a corrupted file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::state::document::Edit;
use crate::state::history::{Carets, Transaction};
use crate::state::tab::Caret;

pub const UNDO: &str = "session/undo.bin";

/// Magic and version in one: a file laid out by a different build reads as
/// "not ours" and is skipped rather than misparsed. There is no migration —
/// it is a cache, and the cost of a format change is one lost history.
const MAGIC: &[u8; 8] = b"TEUNDO02";

/// One entry per document that was open, so this is the tab ceiling the
/// session file already keeps.
pub const MAX_DOCS: usize = 64;
/// The whole file. Read in one go on the first undo, so it is what that
/// keystroke can afford to wait for, not what a disk can hold.
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
/// And one document's share of it, so that one file with a day of edits in it
/// cannot leave the other sixty-three with nothing.
pub const MAX_DOC_BYTES: usize = 512 * 1024;

/// What identifies the text an entry belongs to. See the module comment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// Length of the buffer in characters.
    pub chars: u64,
    /// Whether that buffer was ahead of its file.
    pub dirty: bool,
    /// The mark of the text the buffer and its file last agreed on —
    /// `Document::disk`, which is the hash of the bytes that were read or
    /// written. Says nothing about a `dirty` buffer, whose text is ahead of
    /// what the file holds and comes back out of `session.json` instead.
    pub mark: u64,
}

impl Stamp {
    /// What to write down for a document. Three fields it already has: no
    /// syscall, no hash, nothing to walk — which is what lets this be taken
    /// wherever a document goes away, and not only on the way out.
    pub fn of(chars: usize, dirty: bool, mark: Option<u64>) -> Stamp {
        Stamp {
            chars: chars as u64,
            dirty,
            mark: mark.unwrap_or_default(),
        }
    }

    /// Whether the buffer in front of us is the one this was written for.
    ///
    /// A clean buffer is answered by the mark alone — it is the hash of the
    /// bytes, so agreeing means the text is the same text. A `dirty` one has
    /// no file to agree with: its text came back out of `session.json`
    /// verbatim and its length is what there is to check.
    ///
    /// A clean buffer that does not know what it agrees with is refused. It is
    /// not a case that arises — a document with a path was read or written,
    /// and both answer with a mark — and guessing in the direction of "yes"
    /// here is what corrupts a file.
    pub fn fits(&self, chars: usize, dirty: bool, mark: Option<u64>) -> bool {
        self.chars == chars as u64
            && self.dirty == dirty
            && (dirty || mark == Some(self.mark))
    }
}

/// One file's history: the stack behind the caret and the stack ahead of it.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub stamp: Stamp,
    pub undo: Vec<Transaction>,
    pub redo: Vec<Transaction>,
}

#[derive(Clone, Debug, Default)]
pub struct Store {
    at: HashMap<PathBuf, Entry>,
    /// The same paths, oldest first. A store is filled as tabs are closed as
    /// well as on the way out, so it needs to know which entry to drop when it
    /// is full — and "the one nobody has touched for longest" is the only
    /// answer that keeps the file you just closed.
    order: Vec<PathBuf>,
}

impl Store {
    /// Newest wins, and the oldest is dropped once there are [`MAX_DOCS`] of
    /// them — the same ceiling the file has, applied where the entries are
    /// made rather than only where they are written, so a day of opening and
    /// closing files cannot grow this without bound.
    pub fn insert(&mut self, path: PathBuf, entry: Entry) {
        self.order.retain(|at| *at != path);
        self.order.push(path.clone());
        self.at.insert(path, entry);
        while self.order.len() > MAX_DOCS {
            let oldest = self.order.remove(0);
            self.at.remove(&oldest);
        }
    }

    /// What is held for a path, without claiming it — which is a question
    /// only a test asks. A history is *taken*: the buffer that gets one owns
    /// it from then on, and reading one without claiming it is how the same
    /// absolute offsets end up offered twice.
    #[cfg(test)]
    pub fn get(&self, path: &Path) -> Option<&Entry> {
        self.at.get(path)
    }

    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }

    /// A history is claimed once: the document that takes it owns it from then
    /// on, and nothing here can hand the same offsets to a second buffer.
    pub fn take(&mut self, path: &Path) -> Option<Entry> {
        self.order.retain(|at| at != path);
        self.at.remove(path)
    }

    /// Take in what was written last time, under what this session already
    /// knows. The store is filled as tabs close, so the file arrives *after*
    /// entries that describe the same paths — and those are the newer ones, by
    /// a session.
    pub fn absorb(&mut self, older: Store) {
        for path in older.order.iter().rev() {
            if self.at.contains_key(path) {
                continue;
            }
            let Some(entry) = older.at.get(path) else {
                continue;
            };
            self.at.insert(path.clone(), entry.clone());
            self.order.insert(0, path.clone());
        }
        while self.order.len() > MAX_DOCS {
            let oldest = self.order.remove(0);
            self.at.remove(&oldest);
        }
    }

    /// A file that moved is still that file, so its history moves with it —
    /// the path itself, and everything under it when a folder was what moved.
    /// One pass over a map with a fixed ceiling, on a rename. Nothing here
    /// touches the filesystem.
    pub fn retarget(&mut self, from: &Path, to: &Path) {
        let moved: Vec<PathBuf> = self
            .at
            .keys()
            .filter(|path| path.as_path() == from || path.starts_with(from))
            .cloned()
            .collect();
        for old in moved {
            let Some(entry) = self.at.remove(&old) else {
                continue;
            };
            let new = if old == from {
                to.to_path_buf()
            } else {
                match old.strip_prefix(from) {
                    Ok(rest) => to.join(rest),
                    Err(_) => continue,
                }
            };
            // Something was already filed under the name this is moving to —
            // a file closed earlier, whose place has now been taken. What
            // moved is what lives there now, so its history is the one that
            // answers for the path, and the one it displaced goes: two
            // entries under one name is one name in the list twice, and a
            // history offered for text that is no longer at it.
            self.at.remove(&new);
            self.order.retain(|at| *at != new);
            // In place, so a rename is not also a bump up the list: nothing
            // about this file was touched, it is only called something else.
            for at in self.order.iter_mut().filter(|at| **at == old) {
                *at = new.clone();
            }
            self.at.insert(new, entry);
        }
    }

    /// Never fails: no file, an unreadable one, or bytes that are not ours all
    /// mean the same thing — nothing was remembered, which is the state every
    /// first run is in.
    pub fn load() -> Store {
        let Some(path) = super::undo_path() else {
            return Store::default();
        };
        match std::fs::read(path) {
            Ok(bytes) => decode(&bytes),
            Err(why) => {
                if why.kind() != std::io::ErrorKind::NotFound {
                    complain!("undo: {why}");
                }
                Store::default()
            }
        }
    }

    /// Written whole, through a temporary file: a crash in the middle of this
    /// must not leave a truncated file where a good one was.
    pub fn save(&self) -> Result<(), String> {
        let path = super::undo_path().ok_or("no config directory")?;
        crate::disk::write(&path, &self.encode())
    }

    /// The file, newest entry first — which is the order the ceilings have to
    /// bite in: what falls off the end is what has been wanted least recently.
    pub fn encode(&self) -> Vec<u8> {
        let entries = self
            .order
            .iter()
            .rev()
            .filter_map(|path| Some((super::name_bytes(path)?, self.at.get(path)?)));

        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(MAGIC);
        // A capacity hint for the reader; only the bytes themselves say how
        // many entries there really are.
        out.extend_from_slice(&0u32.to_le_bytes());
        let mut count = 0u32;
        for (path, entry) in entries.take(MAX_DOCS) {
            let at = out.len();
            encode_one(&mut out, path, entry);
            if out.len() > MAX_BYTES {
                out.truncate(at);
                break;
            }
            count += 1;
        }
        out[8..12].copy_from_slice(&count.to_le_bytes());
        out
    }
}

/// One entry: the path, the stamp, then the two stacks.
fn encode_one(out: &mut Vec<u8>, path: &[u8], entry: &Entry) {
    put_bytes(out, path);
    put(out, entry.stamp.chars);
    out.push(u8::from(entry.stamp.dirty));
    put(out, entry.stamp.mark);
    // The undo stack is offered the whole of one document's budget and the
    // redo stack gets what is left: going back is what the ceiling is for, and
    // going forward again is only reachable through it.
    let spent = encode_stack(out, &entry.undo, MAX_DOC_BYTES);
    encode_stack(out, &entry.redo, MAX_DOC_BYTES.saturating_sub(spent));
}

/// The newest end of a stack that fits in `budget`.
///
/// The *tail*, because a stack is walked from its top: the transaction the
/// next Ctrl+Z takes back is the last one, and a history missing its newest
/// steps is a history of somewhere the file has not been. And contiguous,
/// because each transaction's offsets assume every later one has been undone
/// first — so a step that does not fit ends the matter, however small the
/// steps below it are.
///
/// Measured rather than encoded. A day's editing can leave a stack far larger
/// than the ceiling, and laying the whole thing out in bytes to keep the last
/// half-megabyte of it would be an allocation the size of the session — so the
/// walk stops at the first step that does not fit and never looks below it.
/// Cost is proportional to what is kept, not to what is remembered.
pub fn tail(stack: &[Transaction], budget: usize) -> &[Transaction] {
    let mut spent = 0usize;
    let mut first = stack.len();
    while first > 0 {
        spent += tx_bytes(&stack[first - 1]);
        if spent > budget {
            break;
        }
        first -= 1;
    }
    &stack[first..]
}

/// What one transaction takes on disk, without laying it out.
fn tx_bytes(tx: &Transaction) -> usize {
    let mut n = varint_bytes(tx.edits.len() as u64);
    for edit in &tx.edits {
        n += varint_bytes(edit.start as u64)
            + varint_bytes(edit.removed.len() as u64)
            + edit.removed.len()
            + varint_bytes(edit.inserted.len() as u64)
            + edit.inserted.len();
    }
    n + caret_bytes(tx.carets.before()) + caret_bytes(tx.carets.after())
}

fn caret_bytes(carets: &[Caret]) -> usize {
    let mut n = varint_bytes(carets.len() as u64);
    for caret in carets {
        n += varint_bytes(caret.cursor as u64) + varint_bytes(caret.anchor as u64) + 1;
        n += caret.goal_col.map_or(0, |goal| varint_bytes(goal as u64));
    }
    n
}

fn varint_bytes(value: u64) -> usize {
    (64 - value.leading_zeros() as usize).div_ceil(7).max(1)
}

/// The tail that fits, oldest first so it decodes straight back into a `Vec`.
/// Returns what it spent.
fn encode_stack(out: &mut Vec<u8>, stack: &[Transaction], budget: usize) -> usize {
    let kept = tail(stack, budget);
    put(out, kept.len() as u64);
    let at = out.len();
    for tx in kept {
        encode_tx(out, tx);
    }
    out.len() - at
}

fn encode_tx(out: &mut Vec<u8>, tx: &Transaction) {
    put(out, tx.edits.len() as u64);
    for edit in &tx.edits {
        put(out, edit.start as u64);
        put_bytes(out, edit.removed.as_bytes());
        put_bytes(out, edit.inserted.as_bytes());
    }
    encode_carets(out, tx.carets.before());
    encode_carets(out, tx.carets.after());
}

fn encode_carets(out: &mut Vec<u8>, carets: &[Caret]) {
    put(out, carets.len() as u64);
    for caret in carets {
        put(out, caret.cursor as u64);
        put(out, caret.anchor as u64);
        // Two flags in one byte: which caret the view follows, and whether a
        // remembered column follows.
        out.push(u8::from(caret.primary) | u8::from(caret.goal_col.is_some()) << 1);
        if let Some(goal) = caret.goal_col {
            put(out, goal as u64);
        }
    }
}

/// Reads until the bytes run out. Anything short of a whole entry is dropped
/// and the entries before it are kept.
pub fn decode(bytes: &[u8]) -> Store {
    let mut store = Store::default();
    if bytes.len() < 12 || &bytes[..8] != MAGIC {
        return store;
    }
    let hint = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    store.at.reserve(hint.min(MAX_DOCS));

    // Read newest first, as it was written, and put in oldest first so that
    // the store agrees with the file about which entry is the stale one.
    let mut r = Reader { bytes, at: 12 };
    let mut read = Vec::with_capacity(hint.min(MAX_DOCS));
    while read.len() < MAX_DOCS {
        let Some(entry) = decode_one(&mut r) else {
            break;
        };
        read.push(entry);
    }
    for (path, entry) in read.into_iter().rev() {
        store.insert(path, entry);
    }
    store
}

fn decode_one(r: &mut Reader<'_>) -> Option<(PathBuf, Entry)> {
    let path = super::named(r.bytes_of()?)?;
    let stamp = Stamp {
        chars: r.varint()?,
        dirty: r.u8()? != 0,
        mark: r.varint()?,
    };
    let undo = decode_stack(r)?;
    let redo = decode_stack(r)?;
    Some((path, Entry { stamp, undo, redo }))
}

fn decode_stack(r: &mut Reader<'_>) -> Option<Vec<Transaction>> {
    let count = r.counted()?;
    let mut stack = Vec::with_capacity(count);
    for _ in 0..count {
        stack.push(decode_tx(r)?);
    }
    Some(stack)
}

fn decode_tx(r: &mut Reader<'_>) -> Option<Transaction> {
    let count = r.counted()?;
    let mut edits = Vec::with_capacity(count);
    for _ in 0..count {
        edits.push(Edit {
            start: r.varint()? as usize,
            removed: std::str::from_utf8(r.bytes_of()?).ok()?.to_string(),
            inserted: std::str::from_utf8(r.bytes_of()?).ok()?.to_string(),
        });
    }
    // The view that recorded these carets is gone — this file outlived the
    // run that wrote it — so they are nobody's in particular and go to
    // whichever view asks. No id either: a state belongs to the run it
    // happened in, and this one is renumbered when a document adopts it.
    Some(Transaction::new(
        Carets::Anyones(decode_carets(r)?, decode_carets(r)?),
        edits,
    ))
}

fn decode_carets(r: &mut Reader<'_>) -> Option<Vec<Caret>> {
    let count = r.counted()?;
    let mut carets = Vec::with_capacity(count);
    for _ in 0..count {
        let cursor = r.varint()? as usize;
        let anchor = r.varint()? as usize;
        let flags = r.u8()?;
        let goal_col = match flags & 0b10 != 0 {
            true => Some(r.varint()? as usize),
            false => None,
        };
        carets.push(Caret {
            cursor,
            anchor,
            goal_col,
            primary: flags & 1 != 0,
        });
    }
    Some(carets)
}

/// LEB128, little end first. Every number written here is a length, an offset
/// or a caret position, and almost all of them are small.
pub(super) fn put(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

pub(super) fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

/// A position in the block. Every read is checked, so a corrupt length can
/// only end the parse — never index past the end, never allocate on a number
/// the file made up.
pub(super) struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    pub(super) fn new(bytes: &'a [u8], at: usize) -> Reader<'a> {
        Reader { bytes, at }
    }
    pub(super) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }
    pub(super) fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    pub(super) fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    pub(super) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    pub(super) fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    pub(super) fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    pub(super) fn varint(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    pub(super) fn bytes_of(&mut self) -> Option<&'a [u8]> {
        let len = self.varint()? as usize;
        self.take(len)
    }
    /// A count, capped at what the bytes left could possibly hold: the reserve
    /// that follows must never believe a number the file made up.
    pub(super) fn counted(&mut self) -> Option<usize> {
        let count = self.varint()? as usize;
        (count <= self.bytes.len() - self.at.min(self.bytes.len())).then_some(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caret(cursor: usize, anchor: usize) -> Caret {
        Caret {
            cursor,
            anchor,
            goal_col: Some(4),
            primary: true,
        }
    }

    fn tx(start: usize, removed: &str, inserted: &str) -> Transaction {
        Transaction::new(
            Carets::Anyones(
                vec![caret(start, start)],
                vec![caret(start + inserted.chars().count(), start)],
            ),
            vec![Edit {
                start,
                removed: removed.to_string(),
                inserted: inserted.to_string(),
            }],
        )
    }

    fn entry(undo: Vec<Transaction>) -> Entry {
        Entry {
            stamp: Stamp {
                chars: 120,
                dirty: false,
                mark: 0x9e37_79b9_7f4a_7c15,
            },
            undo,
            redo: vec![tx(9, "", "z")],
        }
    }

    #[test]
    fn a_history_comes_back_exactly_as_it_went_in() {
        let mut store = Store::default();
        store.insert(
            PathBuf::from("/tmp/a with spaces.rs"),
            entry(vec![tx(0, "", "hello"), tx(5, "lo", "p")]),
        );
        let back = decode(&store.encode());

        let got = back.get(Path::new("/tmp/a with spaces.rs")).unwrap();
        assert_eq!(got.stamp, store.get(Path::new("/tmp/a with spaces.rs")).unwrap().stamp);
        assert_eq!(got.undo.len(), 2);
        assert_eq!(got.undo[1].edits[0].start, 5);
        assert_eq!(got.undo[1].edits[0].removed, "lo");
        assert_eq!(got.undo[1].edits[0].inserted, "p");
        assert_eq!(got.undo[0].carets.before()[0].cursor, 0);
        assert_eq!(got.undo[0].carets.after()[0].cursor, 5);
        assert_eq!(got.undo[0].carets.after()[0].goal_col, Some(4));
        assert!(got.undo[0].carets.after()[0].primary);
        assert_eq!(got.redo.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_keeps_its_history() {
        let name: PathBuf = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"/tmp/caf\xe9.txt").into();
        let mut store = Store::default();
        store.insert(name.clone(), entry(vec![tx(0, "", "hello")]));
        assert_eq!(decode(&store.encode()).get(&name).unwrap().undo.len(), 1);
    }

    /// The ceiling drops the *bottom* of a stack: undo is walked from the top,
    /// so the steps nearest the caret are the ones that have to survive.
    #[test]
    fn the_oldest_steps_are_the_ones_that_do_not_fit() {
        let big = "x".repeat(64 * 1024);
        let stack: Vec<Transaction> = (0..40).map(|i| tx(i, "", &big)).collect();
        let mut store = Store::default();
        store.insert(PathBuf::from("/tmp/a.rs"), entry(stack));

        let bytes = store.encode();
        assert!(bytes.len() <= MAX_BYTES);
        let back = decode(&bytes);
        let got = back.get(Path::new("/tmp/a.rs")).unwrap();
        assert!(!got.undo.is_empty() && got.undo.len() < 40, "{}", got.undo.len());
        // The last step recorded is the first one undone, so it is in.
        assert_eq!(got.undo.last().unwrap().edits[0].start, 39);
    }

    /// The ceiling is enforced by measuring rather than by laying bytes down,
    /// so the two have to agree exactly — a measurement that ran short would
    /// put the file over its ceiling, and one that ran long would quietly drop
    /// steps that fitted.
    #[test]
    fn what_a_step_is_measured_at_is_what_it_takes() {
        let cases = [
            tx(0, "", ""),
            tx(127, "a", "bb"),
            tx(128, "", &"x".repeat(300)),
            tx(1 << 20, "removed text", "𝔘𝔫𝔦𝔠𝔬𝔡𝔢"),
        ];
        for case in cases {
            // A caret with no remembered column, and one that has one.
            let mut before = case.carets.before().to_vec();
            before.push(Caret { cursor: 9, anchor: 2, goal_col: None, primary: false });
            let mut after = case.carets.after().to_vec();
            after.push(Caret { cursor: 300, anchor: 0, goal_col: Some(1 << 30), primary: false });
            let case = Transaction::new(Carets::Anyones(before, after), case.edits);
            let mut out = Vec::new();
            encode_tx(&mut out, &case);
            assert_eq!(out.len(), tx_bytes(&case));
        }
    }

    /// A single transaction over the ceiling takes the whole stack with it:
    /// undo has to be contiguous from the top, so there is no honest way to
    /// keep the steps underneath one that could not be written.
    #[test]
    fn a_step_too_big_to_keep_keeps_nothing() {
        let huge = "x".repeat(MAX_DOC_BYTES + 1);
        let mut store = Store::default();
        store.insert(
            PathBuf::from("/tmp/a.rs"),
            entry(vec![tx(0, "", "small"), tx(5, "", &huge)]),
        );
        let back = decode(&store.encode());
        assert!(back.get(Path::new("/tmp/a.rs")).unwrap().undo.is_empty());
    }

    /// The file is bounded whatever is in it, and the entries that fit are
    /// whole.
    #[test]
    fn the_file_stays_under_its_ceiling() {
        let big = "y".repeat(32 * 1024);
        let mut store = Store::default();
        for i in 0..MAX_DOCS * 2 {
            let stack: Vec<Transaction> = (0..30).map(|j| tx(j, "", &big)).collect();
            store.insert(PathBuf::from(format!("/home/someone/project/file-{i}.rs")), entry(stack));
        }
        let bytes = store.encode();
        assert!(bytes.len() <= MAX_BYTES, "{} bytes", bytes.len());
        let back = decode(&bytes);
        assert!(!back.at.is_empty() && back.at.len() <= MAX_DOCS);
        for entry in back.at.values() {
            assert!(!entry.undo.is_empty());
        }
    }

    /// Nothing a file can say may make this allocate wildly, index past the
    /// end, or panic — it is a cache, and the only cost of nonsense in it is
    /// that it is not read.
    #[test]
    fn nonsense_decodes_to_nothing_rather_than_panicking() {
        assert!(decode(&[]).at.is_empty());
        assert!(decode(b"not ours at all!!").at.is_empty());
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&bytes).at.is_empty());
        // Ours, with a path length nothing follows.
        bytes.extend_from_slice(&[0xff, 0xff, 0xff, 0x7f]);
        assert!(decode(&bytes).at.is_empty());
        // And a stack claiming four billion transactions in nine bytes.
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(1);
        bytes.push(b'a');
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x7f]);
        assert!(decode(&bytes).at.is_empty());
    }

    /// A file cut off mid-write keeps everything that was whole.
    #[test]
    fn truncation_costs_the_tail_and_nothing_else() {
        let mut store = Store::default();
        for i in 0..20 {
            store.insert(
                PathBuf::from(format!("/tmp/{i:02}.rs")),
                entry(vec![tx(i, "", "hello")]),
            );
        }
        let whole = store.encode();
        let cut = decode(&whole[..whole.len() - 20]);
        assert!(cut.at.len() >= 15 && cut.at.len() < 20, "{}", cut.at.len());
        for (path, entry) in &cut.at {
            let i: usize = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
            assert_eq!(entry.undo[0].edits[0].start, i);
        }
    }

    /// A folder renamed above a remembered file: the history moves with it,
    /// because it is still that file.
    #[test]
    fn a_history_follows_the_file_that_moved() {
        let mut store = Store::default();
        store.insert(PathBuf::from("/p/src/a.rs"), entry(vec![tx(1, "", "a")]));
        store.insert(PathBuf::from("/p/src/deep/b.rs"), entry(vec![tx(2, "", "b")]));
        store.insert(PathBuf::from("/p/other.rs"), entry(vec![tx(3, "", "c")]));

        store.retarget(Path::new("/p/src"), Path::new("/p/lib"));
        assert!(store.get(Path::new("/p/src/a.rs")).is_none());
        assert_eq!(store.get(Path::new("/p/lib/a.rs")).unwrap().undo[0].edits[0].start, 1);
        assert_eq!(store.get(Path::new("/p/lib/deep/b.rs")).unwrap().undo[0].edits[0].start, 2);
        // A sibling whose name merely starts the same way stays put.
        assert_eq!(store.get(Path::new("/p/other.rs")).unwrap().undo[0].edits[0].start, 3);
    }

    /// The guard against replaying a history into text it was not recorded
    /// against. A buffer of a different length, one that is unsaved when the
    /// history belongs to the file, and — the case only the mark can catch —
    /// one whose file has been written by something else since, leaving the
    /// length exactly as it was.
    #[test]
    fn a_stamp_only_fits_the_text_it_was_written_for() {
        let stamp = Stamp {
            chars: 120,
            dirty: false,
            mark: 7,
        };
        assert!(stamp.fits(120, false, Some(7)));
        assert!(!stamp.fits(121, false, Some(7)));
        assert!(!stamp.fits(120, true, Some(7)));
        assert!(
            !stamp.fits(120, false, Some(8)),
            "the same length is not the same text"
        );
        assert!(
            !stamp.fits(120, false, None),
            "a clean buffer that cannot say what it agrees with is refused"
        );

        // An unsaved buffer has no file to agree with: its text came back out
        // of the session file, and the mark says nothing about it.
        let unsaved = Stamp { chars: 4, dirty: true, mark: 0 };
        assert!(unsaved.fits(4, true, None));
        assert!(unsaved.fits(4, true, Some(99)));
        assert!(!unsaved.fits(5, true, None));
    }

    /// A file moved onto a name something else was filed under. The fifth
    /// rule says the two documents become one; the same has to happen here, or
    /// the list holds one name twice and a history is offered for text that is
    /// no longer at it.
    #[test]
    fn a_file_moved_onto_another_takes_its_place_in_the_store() {
        let mut store = Store::default();
        let (from, onto) = (PathBuf::from("/tmp/from.rs"), PathBuf::from("/tmp/onto.rs"));
        store.insert(onto.clone(), entry(vec![tx(0, "", "displaced")]));
        store.insert(from.clone(), entry(vec![tx(0, "", "moved")]));

        store.retarget(&from, &onto);
        assert!(store.get(&from).is_none(), "nothing is left at the old name");
        assert_eq!(
            store.get(&onto).unwrap().undo[0].edits[0].inserted,
            "moved",
            "what moved there is what answers for the name"
        );
        assert_eq!(store.at.len(), 1);
        assert_eq!(store.order.len(), 1, "and the name is in the list once");

        // Which is what the file says too.
        let back = decode(&store.encode());
        assert_eq!(back.at.len(), 1);
        assert_eq!(back.get(&onto).unwrap().undo[0].edits[0].inserted, "moved");
    }

    /// Bounded where the entries are made, not only where they are written: a
    /// day of opening and closing files must not grow this without bound. What
    /// falls off is the entry nobody has touched for longest, and the one just
    /// closed is always kept.
    #[test]
    fn the_store_keeps_the_newest_and_drops_the_oldest() {
        let mut store = Store::default();
        for n in 0..MAX_DOCS + 8 {
            store.insert(PathBuf::from(format!("/tmp/{n}.rs")), entry(vec![tx(0, "", "a")]));
        }
        assert_eq!(store.at.len(), MAX_DOCS);
        assert!(store.get(Path::new("/tmp/0.rs")).is_none(), "the oldest went");
        let newest = format!("/tmp/{}.rs", MAX_DOCS + 7);
        assert!(store.get(Path::new(&newest)).is_some(), "the newest stayed");

        // Touched again, so it is not the oldest any more.
        let kept = PathBuf::from(format!("/tmp/{}.rs", MAX_DOCS + 2));
        store.insert(kept.clone(), entry(vec![tx(0, "", "b")]));
        for n in 100..108 {
            store.insert(PathBuf::from(format!("/tmp/{n}.rs")), entry(vec![tx(0, "", "c")]));
        }
        assert_eq!(store.at.len(), MAX_DOCS);
        assert!(store.get(&kept).is_some(), "wanted recently, so still here");

        // And the file agrees: the newest is written first, so the ceilings
        // bite on the entries nobody has wanted.
        let back = decode(&store.encode());
        assert!(back.get(&kept).is_some());
        assert!(back.get(Path::new("/tmp/107.rs")).is_some());
    }

    /// The file arrives after a session has been running, so what it holds is
    /// a session older than anything already here: entries in hand win, and
    /// the ones the file adds are the older end of the list.
    #[test]
    fn what_the_file_holds_goes_under_what_the_session_knows() {
        let path = PathBuf::from("/tmp/both.rs");
        let mut session = Store::default();
        session.insert(path.clone(), entry(vec![tx(0, "", "session")]));

        let mut file = Store::default();
        file.insert(path.clone(), entry(vec![tx(0, "", "file")]));
        file.insert(PathBuf::from("/tmp/only-in-the-file.rs"), entry(vec![tx(0, "", "x")]));

        session.absorb(file);
        assert_eq!(
            session.get(&path).unwrap().undo[0].edits[0].inserted,
            "session",
            "a tab closed this session is newer than the file"
        );
        assert!(
            session.get(Path::new("/tmp/only-in-the-file.rs")).is_some(),
            "and what only the file had is kept"
        );
        // The file's entries are the older end, so they are the first to go.
        for n in 0..MAX_DOCS {
            session.insert(PathBuf::from(format!("/tmp/new{n}.rs")), entry(vec![]));
        }
        assert!(session.get(Path::new("/tmp/only-in-the-file.rs")).is_none());
    }

    /// The stamp goes through the file with the history it guards. A mark
    /// wider than a byte is a varint like every other number here, and comes
    /// back as itself.
    #[test]
    fn a_stamp_survives_the_round_trip() {
        let mut store = Store::default();
        let path = PathBuf::from("/tmp/marked.rs");
        store.insert(
            path.clone(),
            Entry {
                stamp: Stamp { chars: 120, dirty: false, mark: u64::MAX },
                undo: vec![tx(0, "", "hello")],
                redo: vec![],
            },
        );
        let back = decode(&store.encode());
        assert_eq!(back.get(&path).unwrap().stamp.mark, u64::MAX);
        assert!(!back.get(&path).unwrap().stamp.dirty);
    }
}
