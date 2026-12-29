//! Where you were in a file, kept for the files that are no longer open.
//!
//! `session.json` remembers the tabs that were open when the editor went; this
//! remembers everything else. Close a file, come back to it next week, and it
//! opens where you left it rather than at line one — which is what "the editor
//! remembers" means to anyone who has more files than tabs.
//!
//! **It is a cache, and it is written as one.** The record is tiny — a scroll
//! offset, the carets, three per-view switches — the file is a flat binary
//! block rather than JSON, and losing it costs the user nothing they can name.
//! That is what makes the ceiling generous: a JSON map of tens of thousands of
//! paths would be a megabyte of quoting to parse before the first frame, where
//! this is one read and one linear pass over fixed-size fields.
//!
//! The rules it lives by:
//!
//! - **Bounded twice.** At most [`MAX_PLACES`] entries and at most
//!   [`MAX_BYTES`] on disk, newest first — a file the user has not touched
//!   since March is the one that goes. Neither the load nor the file can grow
//!   with the size of the projects worked on.
//! - **Recorded when a view goes, not while it moves.** A live view already
//!   owns its scroll and carets; this only needs them when the last tab onto a
//!   file closes, and on the way out. So scrolling writes nothing.
//! - **Truncation is survivable.** Entries are read until the bytes run out
//!   and whatever was whole is kept, so a file cut short by a full disk or a
//!   kill costs the tail of the list rather than the list.
//! - **Never authoritative.** Carets are clamped to the document that is
//!   actually there ([`ViewSession`] restore does it), because the file has
//!   very likely changed since — by another program, by another machine, or by
//!   this editor before the record was written.

use crate::state::fold::Told;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::settings::STICKY_HEADER_LINES;
use super::session::{ViewPrefs, ViewSession};

pub const PLACES: &str = "session/places.bin";

/// Magic and version in one: the last byte is the format, so a file written by
/// a build that laid the fields out differently reads as "not ours" and is
/// skipped rather than misparsed.
const MAGIC: &[u8; 8] = b"TEPLACE3";

/// How many files are remembered. Around 80 bytes each in the ordinary case,
/// so this is a megabyte and change — a number chosen to be more files than
/// anyone opens between spring cleanings, not a number the format struggles
/// with.
pub const MAX_PLACES: usize = 16_384;
/// And the ceiling that actually binds when entries are fat: an entry carries
/// its carets, and a file left with many of them is much larger than the
/// ordinary one. Whatever fits under this, newest first.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Carets kept per file. The session file keeps 512 for a tab that is *open*,
/// where they are the arrangement you were working in; this is a file you
/// closed, and coming back to a handful is coming back to the same place.
pub const MAX_CARETS: usize = 32;
/// And folds, for the same reason: a file you closed with three hundred blocks
/// collapsed is one you are coming back to read, not one whose every fold has
/// to survive the trip.
pub const MAX_FOLDS: usize = 64;

/// One file's place, and when it was last put here — what decides which
/// entries survive the ceiling.
#[derive(Clone, Debug, Default)]
pub struct Place {
    pub view: ViewSession,
    /// Unix seconds. Only ever compared with another of these, so a clock that
    /// disagrees with the world costs nothing.
    pub seen: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Places {
    at: HashMap<PathBuf, Place>,
}

impl Places {
    /// Where a file was left, if it is still remembered.
    pub fn get(&self, path: &Path) -> Option<&ViewSession> {
        self.at.get(path).map(|place| &place.view)
    }

    /// A view has gone; this is where it was. Replaces whatever was there —
    /// the last look at a file is the one worth coming back to.
    pub fn record(&mut self, path: PathBuf, mut view: ViewSession) {
        view.carets.truncate(MAX_CARETS);
        view.folds.truncate(MAX_FOLDS);
        view.told_folds.truncate(MAX_FOLDS);
        self.at.insert(path, Place { view, seen: now() });
    }

    /// A file that moved is still that file, so its place moves with it — the
    /// path itself, and everything under it when a folder was what moved.
    ///
    /// One pass over a map with a fixed ceiling, on a rename, which is a thing
    /// a person does by hand. Nothing here touches the filesystem: what moved
    /// is known from the two paths, never by looking to see what was there.
    pub fn retarget(&mut self, from: &Path, to: &Path) {
        let moved: Vec<PathBuf> = self
            .at
            .keys()
            .filter(|path| path.as_path() == from || path.starts_with(from))
            .cloned()
            .collect();
        for old in moved {
            let Some(place) = self.at.remove(&old) else {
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
            self.at.insert(new, place);
        }
    }

    /// Never fails: no file, an unreadable one, or bytes that are not ours all
    /// mean the same thing — nothing is remembered yet, which is a state the
    /// editor has to work in anyway.
    pub fn load() -> Places {
        let Some(path) = super::places_path() else {
            return Places::default();
        };
        match std::fs::read(path) {
            Ok(bytes) => decode(&bytes),
            Err(_) => Places::default(),
        }
    }

    /// Written whole, through a temporary file: a crash in the middle of this
    /// must not leave a truncated file where a good one was. Decoding survives
    /// truncation anyway — this is so that it never has to.
    pub fn save(&self) -> Result<(), String> {
        let path = super::places_path().ok_or("no config directory")?;
        crate::disk::write(&path, &self.encode())
    }

    /// The file, newest first and cut at whichever ceiling comes first.
    ///
    /// The sort is over the whole map, which is why it happens here — on the
    /// way out, once — rather than on every record.
    pub fn encode(&self) -> Vec<u8> {
        let mut entries: Vec<(&PathBuf, &Place)> = self
            .at
            .iter()
            .filter(|(path, _)| super::name_bytes(path).is_some())
            .collect();
        entries.sort_unstable_by(|a, b| b.1.seen.cmp(&a.1.seen).then_with(|| a.0.cmp(b.0)));

        let mut out = Vec::with_capacity(1024);
        out.extend_from_slice(MAGIC);
        // Patched once the entries are laid down: it is a capacity hint for
        // the reader, and only the bytes themselves say how many there really
        // are.
        out.extend_from_slice(&0u32.to_le_bytes());
        let mut count = 0u32;
        for (path, place) in entries.into_iter().take(MAX_PLACES) {
            let at = out.len();
            encode_one(&mut out, super::name_bytes(path).unwrap_or_default(), place);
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

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// On the head of a fold that is followed by its end and its mark.
const TOLD: u64 = 1 << 63;

/// One entry: path, when it was seen, where it was scrolled to, how it drew
/// itself, and its carets. Fixed little-endian fields, lengths ahead of the
/// things they measure.
fn encode_one(out: &mut Vec<u8>, path: &[u8], place: &Place) {
    let view = &place.view;
    out.extend_from_slice(&(path.len().min(u16::MAX as usize) as u16).to_le_bytes());
    out.extend_from_slice(&path[..path.len().min(u16::MAX as usize)]);
    out.extend_from_slice(&place.seen.to_le_bytes());
    // A scroll that is not a number is a scroll of zero: it can only have come
    // from arithmetic on an empty view, and writing it down would restore a
    // view that cannot be scrolled back out of.
    out.extend_from_slice(&finite(view.scroll_y as f32).to_le_bytes());
    out.extend_from_slice(&finite(view.scroll_x).to_le_bytes());
    out.extend_from_slice(&pack(&view.prefs).to_le_bytes());
    let carets = &view.carets[..view.carets.len().min(MAX_CARETS)];
    out.extend_from_slice(&(carets.len() as u16).to_le_bytes());
    for (anchor, cursor) in carets {
        out.extend_from_slice(&(*anchor as u64).to_le_bytes());
        out.extend_from_slice(&(*cursor as u64).to_le_bytes());
    }
    // The line each fold starts on, and nothing about where it ends: the file
    // is very likely to have changed since, and the block is measured again
    // against the text it comes back to.
    let folds = &view.folds[..view.folds.len().min(MAX_FOLDS)];
    let told = &view.told_folds[..view.told_folds.len().min(MAX_FOLDS)];
    out.extend_from_slice(&((folds.len() + told.len()) as u16).to_le_bytes());
    for head in folds {
        out.extend_from_slice(&(*head as u64).to_le_bytes());
    }
    // Where one of these ends is known by nobody but the server.
    for block in told {
        for part in [block.head as u64 | TOLD, block.end as u64, block.mark] {
            out.extend_from_slice(&part.to_le_bytes());
        }
    }
}

fn finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// A switch is three-valued on the way in — off, on, or "whatever the setting
/// says", which is what a view that never disagreed with the preference has —
/// so it is two bits rather than one.
/// The view's own answers, two bits each: nothing said, `false`, `true`.
/// Nothing said is the common case and is what a fresh view has for all of
/// them, so an entry for a file nobody has toggled anything in costs the four
/// bytes and says nothing.
fn pack(prefs: &ViewPrefs) -> u32 {
    let mut out = 0;
    for (at, value) in fields(prefs).iter().enumerate() {
        out |= bits(*value) << (at * 2);
    }
    let lines = prefs.sticky_header_lines.map_or(0, |lines| lines.min(*STICKY_HEADER_LINES.end()));
    out | (lines as u32) << STICKY_LINES_AT
}

fn unpack(flags: u32) -> ViewPrefs {
    let mut prefs = ViewPrefs::default();
    let mut at = 0;
    let mut take = |slot: &mut Option<bool>| {
        *slot = unbits(flags >> (at * 2));
        at += 1;
    };
    take(&mut prefs.word_wrap);
    take(&mut prefs.minimap);
    take(&mut prefs.current_line);
    take(&mut prefs.show_whitespace);
    take(&mut prefs.indent_guides);
    take(&mut prefs.show_gutter);
    take(&mut prefs.show_line_numbers);
    take(&mut prefs.folding);
    take(&mut prefs.sticky_headers);
    take(&mut prefs.inlay_hints);
    take(&mut prefs.semantic_colors);
    take(&mut prefs.show_changes);
    let lines = (flags >> STICKY_LINES_AT) as usize;
    prefs.sticky_header_lines = (lines > 0).then_some(lines);
    prefs
}

/// Where the one that is a number goes: over the bits of all the `fields`, and
/// zero for nothing said.
const STICKY_LINES_AT: usize = FIELDS * 2;
const FIELDS: usize = 12;

/// The order the two halves agree on, and the only place it is written down.
fn fields(prefs: &ViewPrefs) -> [Option<bool>; FIELDS] {
    [
        prefs.word_wrap,
        prefs.minimap,
        prefs.current_line,
        prefs.show_whitespace,
        prefs.indent_guides,
        prefs.show_gutter,
        prefs.show_line_numbers,
        prefs.folding,
        prefs.sticky_headers,
        prefs.inlay_hints,
        prefs.semantic_colors,
        prefs.show_changes,
    ]
}

fn bits(value: Option<bool>) -> u32 {
    match value {
        None => 0,
        Some(false) => 1,
        Some(true) => 2,
    }
}

fn unbits(value: u32) -> Option<bool> {
    match value & 0b11 {
        1 => Some(false),
        2 => Some(true),
        _ => None,
    }
}

/// Reads until the bytes run out. Anything short of a whole entry is dropped
/// and the entries before it are kept — the tail of a file cut off mid-write
/// is the only thing a truncation costs.
pub fn decode(bytes: &[u8]) -> Places {
    let mut places = Places::default();
    if bytes.len() < 12 || &bytes[..8] != MAGIC {
        return places;
    }
    let hint = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    places.at.reserve(hint.min(MAX_PLACES));

    let mut r = Reader { bytes, at: 12 };
    while places.at.len() < MAX_PLACES {
        let Some((path, place)) = decode_one(&mut r) else {
            break;
        };
        places.at.insert(path, place);
    }
    places
}

fn decode_one(r: &mut Reader<'_>) -> Option<(PathBuf, Place)> {
    let len = r.u16()? as usize;
    let path = super::named(r.take(len)?)?;
    let seen = r.u64()?;
    let scroll_y = r.f32()?;
    let scroll_x = r.f32()?;
    let flags = r.u32()?;
    let count = (r.u16()? as usize).min(MAX_CARETS);
    let mut carets = Vec::with_capacity(count);
    for _ in 0..count {
        carets.push((r.u64()? as usize, r.u64()? as usize));
    }
    let folded = (r.u16()? as usize).min(MAX_FOLDS * 2);
    let (mut folds, mut told_folds) = (Vec::with_capacity(folded), Vec::new());
    for _ in 0..folded {
        match r.u64()? {
            head if head & TOLD == 0 => folds.push(head as usize),
            head => told_folds.push(Told { head: (head ^ TOLD) as usize, end: r.u64()? as usize, mark: r.u64()? }),
        }
    }
    let view = ViewSession {
        // Not the row inside a wrapped line: a place is where in the *file*
        // you were, and the file is very likely to be wrapped at a different
        // width the next time it is opened. `session.json` carries it for the
        // views that were actually on screen, where the width is the one they
        // were laid out at.
        scroll_row: 0,
        scroll_y: finite(scroll_y) as f64,
        scroll_x: finite(scroll_x),
        carets,
        prefs: unpack(flags),
        folds,
        told_folds,
    };
    Some((path, Place { view, seen }))
}

/// A position in the block. Every read is checked, so a corrupt length can
/// only end the parse — never index past the end, never allocate on a number
/// the file made up.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let slice = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(slice)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn f32(&mut self) -> Option<f32> {
        Some(f32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(scroll: f64, carets: Vec<(usize, usize)>) -> ViewSession {
        ViewSession {
            scroll_y: scroll,
            scroll_row: 0,
            scroll_x: 3.5,
            carets,
            prefs: ViewPrefs {
                word_wrap: Some(true),
                current_line: Some(false),
                folding: Some(true),
                sticky_header_lines: Some(*STICKY_HEADER_LINES.end()),
                ..Default::default()
            },
            folds: vec![7, 40],
            told_folds: vec![Told { head: 1, end: 3, mark: u64::MAX }],
        }
    }

    #[test]
    fn a_place_comes_back_exactly_as_it_went_in() {
        let mut places = Places::default();
        places.record(PathBuf::from("/tmp/a.rs"), view(120.0, vec![(4, 9), (20, 20)]));
        places.record(PathBuf::from("/tmp/b with spaces.rs"), view(0.0, vec![]));

        let back = decode(&places.encode());
        assert_eq!(back.at.len(), 2);
        let a = back.get(Path::new("/tmp/a.rs")).unwrap();
        assert_eq!(a.scroll_y, 120.0);
        assert_eq!(a.scroll_x, 3.5);
        assert_eq!(a.carets, vec![(4, 9), (20, 20)]);
        assert_eq!(a.prefs.word_wrap, Some(true));
        assert_eq!(a.prefs.minimap, None, "what a view never said stays unsaid");
        assert_eq!(a.prefs.current_line, Some(false));
        // The last of the eight, which is what says the whole word made it.
        assert_eq!(a.prefs.folding, Some(true));
        assert!(back.get(Path::new("/tmp/b with spaces.rs")).is_some());
        assert!(back.get(Path::new("/tmp/never.rs")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_keeps_its_place() {
        use std::os::unix::ffi::OsStrExt;
        let name = |bytes| PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
        let mut places = Places::default();
        places.record(name(b"/tmp/caf\xe9.txt"), view(120.0, vec![(4, 9)]));
        let back = decode(&places.encode());
        assert_eq!(back.get(&name(b"/tmp/caf\xe9.txt")).unwrap().carets, vec![(4, 9)]);
        assert!(back.get(&name(b"/tmp/caf\xe8.txt")).is_none());
    }

    /// Nothing a file can say may make this allocate wildly, index past the
    /// end, or panic — it is a cache on disk, and the only cost of nonsense in
    /// it is that it is not read.
    #[test]
    fn nonsense_decodes_to_nothing_rather_than_panicking() {
        assert!(decode(&[]).at.is_empty());
        assert!(decode(b"not ours at all").at.is_empty());
        // Ours, but claiming four billion entries and holding none.
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode(&bytes).at.is_empty());
        // A path length nothing follows.
        bytes.extend_from_slice(&9000u16.to_le_bytes());
        assert!(decode(&bytes).at.is_empty());
    }

    /// A file cut off mid-write keeps everything that was whole.
    #[test]
    fn truncation_costs_the_tail_and_nothing_else() {
        let mut places = Places::default();
        for i in 0..20 {
            places.record(PathBuf::from(format!("/tmp/{i}.rs")), view(i as f64, vec![(i, i)]));
        }
        let whole = places.encode();
        let cut = decode(&whole[..whole.len() - 30]);
        assert!(cut.at.len() >= 15 && cut.at.len() < 20, "{}", cut.at.len());
        // And what survived is not garbled.
        for (path, place) in &cut.at {
            let i: f64 = path.file_stem().unwrap().to_str().unwrap().parse().unwrap();
            assert_eq!(place.view.scroll_y, i);
        }
    }

    /// The ceiling is on the file, not on the map: the oldest entries are what
    /// does not fit, and the newest are always there.
    #[test]
    fn the_oldest_places_are_the_ones_that_do_not_fit() {
        let mut places = Places::default();
        for i in 0..MAX_PLACES + 500 {
            let path = PathBuf::from(format!("/tmp/{i}.rs"));
            places.at.insert(
                path,
                Place {
                    view: view(i as f64, vec![]),
                    seen: i as u64,
                },
            );
        }
        let back = decode(&places.encode());
        assert_eq!(back.at.len(), MAX_PLACES);
        // The last one recorded is in; the first one is not.
        assert!(back.get(Path::new("/tmp/16883.rs")).is_some());
        assert!(back.get(Path::new("/tmp/0.rs")).is_none());
    }

    /// Fat entries hit the byte ceiling before the entry one, and the file
    /// still comes in under it.
    #[test]
    fn a_file_of_crowded_places_still_fits_under_the_ceiling() {
        let mut places = Places::default();
        let carets: Vec<(usize, usize)> = (0..MAX_CARETS * 4).map(|i| (i, i + 1)).collect();
        for i in 0..MAX_PLACES {
            places.at.insert(
                PathBuf::from(format!("/home/someone/projects/deep/enough/name-{i}.rs")),
                Place {
                    view: view(i as f64, carets.clone()),
                    seen: i as u64,
                },
            );
        }
        let bytes = places.encode();
        assert!(bytes.len() <= MAX_BYTES, "{} bytes", bytes.len());
        let back = decode(&bytes);
        assert!(!back.at.is_empty() && back.at.len() < MAX_PLACES);
        // Trimmed to what the format keeps, not to what the view had.
        let kept = back.at.values().next().unwrap();
        assert_eq!(kept.view.carets.len(), MAX_CARETS);
    }

    /// A folder renamed above a remembered file: the place moves with it,
    /// because it is still that file.
    #[test]
    fn a_place_follows_the_file_that_moved() {
        let mut places = Places::default();
        places.record(PathBuf::from("/p/src/a.rs"), view(10.0, vec![]));
        places.record(PathBuf::from("/p/src/deep/b.rs"), view(20.0, vec![]));
        places.record(PathBuf::from("/p/other.rs"), view(30.0, vec![]));

        places.retarget(Path::new("/p/src"), Path::new("/p/lib"));
        assert!(places.get(Path::new("/p/src/a.rs")).is_none());
        assert_eq!(places.get(Path::new("/p/lib/a.rs")).unwrap().scroll_y, 10.0);
        assert_eq!(places.get(Path::new("/p/lib/deep/b.rs")).unwrap().scroll_y, 20.0);
        // And a sibling whose name merely starts the same way stays put.
        assert_eq!(places.get(Path::new("/p/other.rs")).unwrap().scroll_y, 30.0);
    }
}
