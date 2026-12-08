//! The colours of the files that were open, kept across a restart.
//!
//! A restored tab used to come up as plain text and take its colours a few
//! frames later: the syntax set is loaded, the file is read, and only then can
//! the colourer start on it. This is the window each open file was last
//! coloured in, written on the way out, so the first frame that shows a file
//! shows it coloured. The colourer still runs and its answer replaces this
//! one — what is kept here is only what to draw until then.
//!
//! **It is a cache, and it is written as one**, like [`super::places`]: a
//! flat binary block with a ceiling, read once at start, and losing it costs a
//! few frames of plain text.
//!
//! **It is never shown for text it was not made from.** What a window of
//! colours says depends on every line above it, on the syntax that read them
//! and on the build doing the reading, so an entry is taken only when all of
//! them are the same (`AppState::adopt_saved_highlights`):
//!
//! - `mark`, the hash of the file's bytes, which every document read from
//!   disk already carries as `Document::disk` — so a buffer with unsaved work
//!   in it is never written here, having no mark to say what it holds;
//! - `syntaxes`, what the colourer says identifies its set
//!   (`Syntaxes::identity`): the editor binary and the user's own definitions,
//!   so a rebuild or a definition dropped in fails closed;
//! - `choice`, the syntax named for the file from the status bar or by its
//!   extension, which beats what the file would otherwise be read as.
//!
//! Only the spans and the scope stacks they index are kept. The prose runs and
//! the colour swatches depend on settings that may have changed since, and
//! they arrive with the colourer's own answer a moment later.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use syntect::parsing::Scope;

use super::undo::{Reader, put, put_bytes};
use crate::syntax::{HighlightMap, Span};

pub const HIGHLIGHTS: &str = "session/highlights.bin";

/// Magic and version in one: a file laid out by a different build reads as
/// "not ours" and is skipped rather than misparsed.
const MAGIC: &[u8; 8] = b"TECOLOR2";

/// The whole file. Read before the first frame, so it is what startup can
/// afford, not what a disk can hold; an ordinary window is a few kilobytes.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

/// One file's colours, and what they were made from.
#[derive(Debug)]
pub struct Saved {
    pub mark: u64,
    pub syntaxes: u64,
    pub choice: Option<String>,
    pub map: HighlightMap,
}

#[derive(Debug, Default)]
pub struct Store {
    at: HashMap<PathBuf, Saved>,
    /// The order the entries are written in, which is the order the ceiling
    /// spares them: what was on screen first.
    order: Vec<PathBuf>,
}

impl Store {
    /// Later inserts are the first to go when the file is full.
    pub fn insert(&mut self, path: PathBuf, saved: Saved) {
        if self.at.insert(path.clone(), saved).is_none() {
            self.order.push(path);
        }
    }

    pub fn take(&mut self, path: &Path) -> Option<Saved> {
        self.order.retain(|at| at != path);
        self.at.remove(path)
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.order
    }

    /// Never fails: no file, an unreadable one, or bytes that are not ours all
    /// mean nothing was kept, and the colourer answers as it always did.
    pub fn load() -> Store {
        let Some(path) = super::highlights_path() else {
            return Store::default();
        };
        match std::fs::read(path) {
            Ok(bytes) => decode(&bytes),
            Err(_) => Store::default(),
        }
    }

    /// Written whole, through a temporary file, like the other caches.
    pub fn save(&self) -> Result<(), String> {
        let path = super::highlights_path().ok_or("no config directory")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, self.encode()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(1024);
        out.extend_from_slice(MAGIC);
        for (path, saved) in self.order.iter().filter_map(|path| Some((path.to_str()?, self.at.get(path)?))) {
            let at = out.len();
            encode_one(&mut out, path, saved);
            if out.len() > MAX_BYTES {
                out.truncate(at);
                break;
            }
        }
        out
    }
}

fn encode_one(out: &mut Vec<u8>, path: &str, saved: &Saved) {
    put_bytes(out, path.as_bytes());
    put(out, saved.mark);
    put(out, saved.syntaxes);
    match &saved.choice {
        Some(choice) => {
            out.push(1);
            put_bytes(out, choice.as_bytes());
        }
        None => out.push(0),
    }
    let map = &saved.map;
    put(out, map.first as u64);
    // Each scope is written once and a stack is a list of indices into those:
    // a minified file's window holds tens of thousands of stacks made of a
    // few hundred scopes.
    let mut names: HashMap<Scope, u64> = HashMap::new();
    let mut table: Vec<Scope> = Vec::new();
    for scope in map.stacks.iter().flat_map(|stack| stack.iter()) {
        names.entry(*scope).or_insert_with(|| {
            table.push(*scope);
            table.len() as u64 - 1
        });
    }
    put(out, table.len() as u64);
    for scope in &table {
        put_bytes(out, scope.build_string().as_bytes());
    }
    put(out, map.stacks.len() as u64);
    for stack in &map.stacks {
        put(out, stack.len() as u64);
        for scope in stack.iter() {
            put(out, names[scope]);
        }
    }
    // Spans are sorted and disjoint, so each is the gap since the last one and
    // its length: small numbers, which is what a varint is for.
    put(out, map.lines.len() as u64);
    for line in &map.lines {
        put(out, line.len() as u64);
        let mut end = 0;
        for span in line.iter() {
            put(out, u64::from(span.start.saturating_sub(end)));
            put(out, u64::from(span.end.saturating_sub(span.start)));
            put(out, u64::from(span.scope));
            end = span.end;
        }
    }
}

/// Reads until the bytes run out, keeping every entry that was whole.
pub fn decode(bytes: &[u8]) -> Store {
    let mut store = Store::default();
    if bytes.get(..8) != Some(MAGIC) {
        return store;
    }
    let mut r = Reader::new(bytes, 8);
    while let Some((path, saved)) = decode_one(&mut r) {
        store.insert(path, saved);
    }
    store
}

fn decode_one(r: &mut Reader<'_>) -> Option<(PathBuf, Saved)> {
    let path = PathBuf::from(std::str::from_utf8(r.bytes_of()?).ok()?);
    let mark = r.varint()?;
    let syntaxes = r.varint()?;
    let choice = match r.u8()? {
        0 => None,
        _ => Some(std::str::from_utf8(r.bytes_of()?).ok()?.to_string()),
    };
    let first = usize::try_from(r.varint()?).ok()?;
    let count = r.counted()?;
    let mut table = Vec::with_capacity(count);
    for _ in 0..count {
        table.push(Scope::new(std::str::from_utf8(r.bytes_of()?).ok()?).ok()?);
    }
    let count = r.counted()?;
    let mut stacks = Vec::with_capacity(count);
    for _ in 0..count {
        let depth = r.counted()?;
        let mut stack = Vec::with_capacity(depth);
        for _ in 0..depth {
            stack.push(*table.get(usize::try_from(r.varint()?).ok()?)?);
        }
        stacks.push(stack.into_boxed_slice());
    }
    let count = r.counted()?;
    let mut lines = Vec::with_capacity(count);
    for _ in 0..count {
        let spans = r.counted()?;
        let mut line = Vec::with_capacity(spans);
        let mut end = 0u32;
        for _ in 0..spans {
            let start = end.checked_add(u32::try_from(r.varint()?).ok()?)?;
            end = start.checked_add(u32::try_from(r.varint()?).ok()?)?;
            let scope = u32::try_from(r.varint()?).ok()?;
            // An index past the table is a file that is not what it claims,
            // and painting it would index out of bounds.
            if scope as usize >= stacks.len() {
                return None;
            }
            line.push(Span { start, end, scope });
        }
        lines.push(line.into_boxed_slice());
    }
    let map = HighlightMap { first, lines, stacks, ..HighlightMap::default() };
    Some((path, Saved { mark, syntaxes, choice, map }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(mark: u64) -> Saved {
        let stacks = vec![
            vec![Scope::new("source.rust").unwrap()].into_boxed_slice(),
            vec![Scope::new("source.rust").unwrap(), Scope::new("keyword.other.rust").unwrap()].into_boxed_slice(),
        ];
        let lines = vec![
            vec![Span { start: 0, end: 2, scope: 1 }, Span { start: 2, end: 9, scope: 0 }].into_boxed_slice(),
            Vec::new().into_boxed_slice(),
        ];
        Saved {
            mark,
            syntaxes: 7,
            choice: Some("Rust".into()),
            map: HighlightMap { first: 40, lines, stacks, ..HighlightMap::default() },
        }
    }

    #[test]
    fn colours_come_back_exactly_as_they_went_in() {
        let mut store = Store::default();
        store.insert(PathBuf::from("/a.rs"), saved(1));
        store.insert(PathBuf::from("/b.rs"), Saved { choice: None, ..saved(2) });
        let mut back = decode(&store.encode());
        assert_eq!(back.paths(), &[PathBuf::from("/a.rs"), PathBuf::from("/b.rs")]);
        let a = back.take(Path::new("/a.rs")).unwrap();
        assert_eq!((a.mark, a.syntaxes, a.choice.as_deref()), (1, 7, Some("Rust")));
        assert_eq!(a.map.first, 40);
        let spans = |map: &HighlightMap| map.line(40).iter().map(|s| (s.start, s.end, s.scope)).collect::<Vec<_>>();
        assert_eq!(spans(&a.map), spans(&saved(1).map));
        assert_eq!(a.map.stacks, saved(1).map.stacks);
        assert_eq!(a.map.line(41).len(), 0);
        assert_eq!(back.take(Path::new("/b.rs")).unwrap().choice, None);
        assert!(back.paths().is_empty());
    }

    #[test]
    fn truncation_costs_the_tail_and_nothing_else() {
        let mut store = Store::default();
        store.insert(PathBuf::from("/a.rs"), saved(1));
        store.insert(PathBuf::from("/b.rs"), saved(2));
        let bytes = store.encode();
        let back = decode(&bytes[..bytes.len() - 3]);
        assert_eq!(back.paths(), &[PathBuf::from("/a.rs")]);
    }

    #[test]
    fn nonsense_decodes_to_nothing_rather_than_panicking() {
        assert!(decode(b"").paths().is_empty());
        assert!(decode(b"TECOLOR2\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff").paths().is_empty());
        let mut store = Store::default();
        let mut bad = saved(1);
        bad.map.lines[0] = vec![Span { start: 0, end: 1, scope: 9 }].into_boxed_slice();
        store.insert(PathBuf::from("/a.rs"), bad);
        assert!(decode(&store.encode()).paths().is_empty());
    }
}
