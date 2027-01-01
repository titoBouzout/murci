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
//! flat binary block with a ceiling, and losing it costs a few frames of plain
//! text. Read on a thread of its own at start, so nothing waits on it — a file
//! that opens before it arrives takes it when it does — and rewritten on exit
//! only when what would be written is not what was read.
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
//! - `color_scopes`, the selector the swatches were found under, since the
//!   swatches are kept too — where they are, not what they say: the value is
//!   read back out of the text when they are taken.
//! - `embeds`, what was read as embedded code — doc examples, `language=`
//!   comments, template tags — which changes the stacks of the lines inside it.
//!
//! The prose runs are not kept: they arrive with the colourer's own answer.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use syntect::parsing::Scope;

use super::undo::{Reader, put, put_bytes};
use crate::syntax::{HighlightMap, Span};

pub const HIGHLIGHTS: &str = "session/highlights.bin";

/// Magic and version in one: a file laid out by a different build reads as
/// "not ours" and is skipped rather than misparsed.
const MAGIC: &[u8; 8] = b"TECOLOR6";

/// The whole file, which the colourer's state for the files that were open
/// has to fit in. An ordinary window is a few kilobytes; one of a minified
/// bundle can be over a megabyte.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

/// One file's colours, and what they were made from. Owned when read, borrowed
/// from the documents when written.
#[derive(Debug)]
pub struct Saved<M = HighlightMap> {
    pub mark: u64,
    pub syntaxes: u64,
    pub choice: Option<std::sync::Arc<str>>,
    pub color_scopes: String,
    pub embeds: crate::syntax::embed::Embeds,
    /// Line, and the columns a swatch spans on it, end exclusive.
    pub swatches: Vec<(usize, u32, u32)>,
    pub map: M,
}

#[derive(Debug, Default)]
pub struct Store {
    at: HashMap<PathBuf, Saved>,
    /// The order they were read in, which is the order they were written in.
    order: Vec<PathBuf>,
    /// What the bytes read hashed to, so an exit that would write them back
    /// unchanged writes nothing.
    read: Option<u64>,
}

impl Store {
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
            Ok(bytes) => Store { read: Some(hash(&bytes)), ..decode(&bytes) },
            Err(why) => {
                if why.kind() != std::io::ErrorKind::NotFound {
                    complain!("highlights: {why}");
                }
                Store::default()
            }
        }
    }

    /// Whether these are the bytes this store was read from.
    pub fn was_read_from(&self, bytes: &[u8]) -> bool {
        self.read == Some(hash(bytes))
    }
}

fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Written whole, through a temporary file, like the other caches.
pub fn save(bytes: &[u8]) -> Result<(), String> {
    let path = super::highlights_path().ok_or("no config directory")?;
    crate::disk::write(&path, bytes)
}

/// The file, in the order given: whatever comes first is what the ceiling
/// spares. An entry too big for what is left is left out and the rest still
/// go in, so one minified bundle cannot cost every other tab its colours.
pub fn encode<'a>(entries: impl IntoIterator<Item = (&'a Path, Saved<&'a HighlightMap>)>) -> Vec<u8> {
    let mut out = Vec::with_capacity(1024);
    out.extend_from_slice(MAGIC);
    for (path, saved) in entries {
        // Not written lossily: a mangled key could match a different file.
        let Some(path) = path.to_str() else {
            continue;
        };
        let at = out.len();
        encode_one(&mut out, path, &saved);
        if out.len() > MAX_BYTES {
            out.truncate(at);
        }
    }
    out
}

fn encode_one(out: &mut Vec<u8>, path: &str, saved: &Saved<&HighlightMap>) {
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
    put_bytes(out, saved.color_scopes.as_bytes());
    out.push(u8::from(saved.embeds.doc_examples));
    out.push(u8::from(saved.embeds.jsdoc_types));
    out.push(u8::from(saved.embeds.language_comments));
    out.push(u8::from(saved.embeds.over_definition));
    put(out, saved.embeds.template_tags.len() as u64);
    for tag in saved.embeds.template_tags.iter() {
        put_bytes(out, tag.as_bytes());
    }
    put(out, saved.swatches.len() as u64);
    let mut line = 0;
    for &(at, start, end) in &saved.swatches {
        put(out, at.saturating_sub(line) as u64);
        put(out, u64::from(start));
        put(out, u64::from(end.saturating_sub(start)));
        line = at;
    }
    let map = saved.map;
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
    put(out, map.lines.len() as u64);
    for line in &map.lines {
        put_spans(out, line);
    }
    put(out, map.above.len() as u64);
    for (line, spans) in &map.above {
        put(out, *line as u64);
        put_spans(out, spans);
    }
    put(out, map.heads.len() as u64);
    for line in &map.heads {
        put(out, *line as u64);
    }
}

/// Spans are sorted and disjoint, so each is the gap since the last one and
/// its length: small numbers, which is what a varint is for.
fn put_spans(out: &mut Vec<u8>, spans: &[Span]) {
    put(out, spans.len() as u64);
    let mut end = 0;
    for span in spans {
        put(out, u64::from(span.start.saturating_sub(end)));
        put(out, u64::from(span.end.saturating_sub(span.start)));
        put(out, u64::from(span.scope));
        end = span.end;
    }
}

/// One line's, each naming one of `stacks` stacks.
fn read_spans(r: &mut Reader<'_>, stacks: usize) -> Option<Box<[Span]>> {
    let count = r.counted()?;
    let mut spans = Vec::with_capacity(count);
    let mut end = 0u32;
    for _ in 0..count {
        let start = end.checked_add(u32::try_from(r.varint()?).ok()?)?;
        end = start.checked_add(u32::try_from(r.varint()?).ok()?)?;
        let scope = u32::try_from(r.varint()?).ok()?;
        // An index past the table is a file that is not what it claims,
        // and painting it would index out of bounds.
        if scope as usize >= stacks {
            return None;
        }
        spans.push(Span { start, end, scope });
    }
    Some(spans.into_boxed_slice())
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
        _ => Some(std::sync::Arc::from(std::str::from_utf8(r.bytes_of()?).ok()?)),
    };
    let color_scopes = std::str::from_utf8(r.bytes_of()?).ok()?.to_string();
    let doc_examples = r.u8()? != 0;
    let jsdoc_types = r.u8()? != 0;
    let language_comments = r.u8()? != 0;
    let over_definition = r.u8()? != 0;
    let tags = r.counted()?;
    let template_tags = (0..tags)
        .map(|_| Some(std::str::from_utf8(r.bytes_of()?).ok()?.to_string()))
        .collect::<Option<Vec<_>>>()?;
    let embeds = crate::syntax::embed::Embeds { doc_examples, jsdoc_types, language_comments, template_tags: template_tags.into(), over_definition };
    let count = r.counted()?;
    let mut swatches = Vec::with_capacity(count);
    let mut line = 0usize;
    for _ in 0..count {
        line = line.checked_add(usize::try_from(r.varint()?).ok()?)?;
        let start = u32::try_from(r.varint()?).ok()?;
        let end = start.checked_add(u32::try_from(r.varint()?).ok()?)?;
        swatches.push((line, start, end));
    }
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
    let lines = (0..count).map(|_| read_spans(r, stacks.len())).collect::<Option<Vec<_>>>()?;
    let count = r.counted()?;
    let above = (0..count)
        .map(|_| Some((usize::try_from(r.varint()?).ok()?, read_spans(r, stacks.len())?)))
        .collect::<Option<Vec<_>>>()?;
    let count = r.counted()?;
    let heads = (0..count).map(|_| usize::try_from(r.varint()?).ok()).collect::<Option<Vec<_>>>()?;
    let map = HighlightMap { first, lines, stacks, above, heads, ..HighlightMap::default() };
    Some((path, Saved { mark, syntaxes, choice, color_scopes, embeds, swatches, map }))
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
            color_scopes: "constant.other.color".into(),
            embeds: crate::user::settings::Settings::default().embeds(),
            swatches: vec![(40, 3, 10), (40, 12, 16), (52, 0, 4)],
            map: HighlightMap {
                first: 40,
                lines,
                stacks,
                above: vec![(3, Box::from([Span { start: 4, end: 6, scope: 1 }]))],
                heads: vec![40, 41],
                ..HighlightMap::default()
            },
        }
    }

    fn write(entries: &[(&str, &Saved)]) -> Vec<u8> {
        encode(entries.iter().map(|(path, s)| {
            let saved = Saved {
                mark: s.mark,
                syntaxes: s.syntaxes,
                choice: s.choice.clone(),
                color_scopes: s.color_scopes.clone(),
                embeds: s.embeds.clone(),
                swatches: s.swatches.clone(),
                map: &s.map,
            };
            (Path::new(*path), saved)
        }))
    }

    #[test]
    fn colours_come_back_exactly_as_they_went_in() {
        let bytes = write(&[("/a.rs", &saved(1)), ("/b.rs", &Saved { choice: None, ..saved(2) })]);
        let mut back = decode(&bytes);
        assert_eq!(back.paths(), &[PathBuf::from("/a.rs"), PathBuf::from("/b.rs")]);
        let a = back.take(Path::new("/a.rs")).unwrap();
        assert_eq!((a.mark, a.syntaxes, a.choice.as_deref()), (1, 7, Some("Rust")));
        assert_eq!((a.color_scopes.as_str(), a.swatches.as_slice()), ("constant.other.color", saved(1).swatches.as_slice()));
        assert_eq!(a.map.heads, [40, 41]);
        let [pinned] = a.map.line(3) else { panic!("{:?}", a.map.above) };
        assert_eq!((pinned.start, pinned.end, pinned.scope), (4, 6, 1));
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
        let bytes = write(&[("/a.rs", &saved(1)), ("/b.rs", &saved(2))]);
        let back = decode(&bytes[..bytes.len() - 3]);
        assert_eq!(back.paths(), &[PathBuf::from("/a.rs")]);
    }

    #[test]
    fn nonsense_decodes_to_nothing_rather_than_panicking() {
        assert!(decode(b"").paths().is_empty());
        assert!(decode(b"TECOLOR3\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff").paths().is_empty());
        let mut bad = saved(1);
        bad.map.lines[0] = vec![Span { start: 0, end: 1, scope: 9 }].into_boxed_slice();
        assert!(decode(&write(&[("/a.rs", &bad)])).paths().is_empty());
    }

    /// One entry over the ceiling is left out, and the ones after it still fit.
    #[test]
    fn a_window_too_big_to_keep_costs_only_itself() {
        let mut huge = saved(1);
        huge.map.lines = vec![huge.map.lines[0].clone(); MAX_BYTES / 4];
        let bytes = write(&[("/huge.js", &huge), ("/b.rs", &saved(2))]);
        assert_eq!(decode(&bytes).paths(), &[PathBuf::from("/b.rs")]);
    }
}
