//! The authoritative buffer. Edits are applied synchronously on the UI thread —
//! a rope splice is sub-microsecond, and routing keystrokes through a worker
//! would only add latency.

use std::path::PathBuf;

use ropey::Rope;

use super::derived::Derived;
use super::tab::Caret;
use crate::syntax::{HighlightMap, Language};

slotmap::new_key_type! {
    pub struct DocId;
}

/// A single splice: replace `removed` at `start` (character index) with `inserted`.
#[derive(Clone, Debug)]
pub struct Edit {
    pub start: usize,
    pub removed: String,
    pub inserted: String,
}

impl Edit {
    pub fn inverse(&self) -> Edit {
        Edit {
            start: self.start,
            removed: self.inserted.clone(),
            inserted: self.removed.clone(),
        }
    }
}

/// A group of edits undone/redone as a unit, plus the carets around them. One
/// keystroke through five carets is one transaction, so one undo puts all five
/// back — anything else and undo would walk backwards through an edit the user
/// experienced as a single action.
#[derive(Clone, Debug)]
pub struct Transaction {
    pub edits: Vec<Edit>,
    pub before: Vec<Caret>,
    pub after: Vec<Caret>,
}

/// Where a character index ends up after a run of edits has been applied.
///
/// The edits must be in the order they were applied, because each one's `start`
/// is in the coordinates that existed at the moment it ran — that is exactly
/// how they are recorded.
///
/// Text arriving exactly *at* the position leaves it alone rather than pushing
/// it along: a caret at the top of a file that someone else typed into stays at
/// the top of the file. A position inside text an edit removed collapses to
/// where that text began, which is the only answer that cannot end up pointing
/// into the middle of something that no longer exists.
pub fn map_position(mut pos: usize, edits: &[Edit]) -> usize {
    for edit in edits {
        let removed = edit.removed.chars().count();
        let inserted = edit.inserted.chars().count();
        if pos <= edit.start {
            continue;
        }
        if pos >= edit.start + removed {
            pos = pos + inserted - removed;
        } else {
            pos = edit.start;
        }
    }
    pos
}

/// A tree-sitter `InputEdit` in plain data, so it can cross a channel.
#[derive(Copy, Clone, Debug)]
pub struct TsEdit {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start_point: (usize, usize),
    pub old_end_point: (usize, usize),
    pub new_end_point: (usize, usize),
}

impl From<TsEdit> for tree_sitter::InputEdit {
    fn from(e: TsEdit) -> Self {
        let pt = |(row, column): (usize, usize)| tree_sitter::Point { row, column };
        tree_sitter::InputEdit {
            start_byte: e.start_byte,
            old_end_byte: e.old_end_byte,
            new_end_byte: e.new_end_byte,
            start_position: pt(e.start_point),
            old_end_position: pt(e.old_end_point),
            new_end_position: pt(e.new_end_point),
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Severity {
    Error,
    Warning,
    Info,
    Hint,
}

/// Positions are LSP-native (line + UTF-16 code unit) and converted to character
/// columns lazily, only for the handful of diagnostics actually on screen.
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub line: usize,
    pub start_u16: usize,
    pub end_line: usize,
    pub end_u16: usize,
    pub severity: Severity,
    pub message: String,
    pub source: Option<String>,
}

pub struct Document {
    pub path: Option<PathBuf>,
    /// What to call it when there is no file to name it after.
    pub label: Option<String>,
    pub text: Rope,
    /// Bumped on every edit. Worker replies carrying a different version are stale.
    pub version: u64,
    pub saved_version: u64,
    pub language: Language,

    pub highlights: Derived<HighlightMap>,
    pub diagnostics: Derived<Vec<Diagnostic>>,

    pub undo: Vec<Transaction>,
    pub redo: Vec<Transaction>,

    /// Tree edits not yet shipped to the highlight worker.
    pub pending_ts_edits: Vec<TsEdit>,
    /// Registered with the language server.
    pub lsp_open: bool,
    /// Edited since the last `didChange` was sent.
    pub lsp_dirty: bool,

    /// Line runs with a grammar of their own — empty for a file, which is one
    /// language throughout. A hover reply is not: its fenced signature is code
    /// and the rest is prose.
    pub segments: Vec<crate::syntax::Segment>,
    /// Text we composed rather than read: there is nothing behind it to write
    /// back to, so editing it would only lose it.
    pub read_only: bool,
}

impl Document {
    pub fn new(path: Option<PathBuf>, text: Rope) -> Self {
        let language = path
            .as_deref()
            .map(Language::from_path)
            .unwrap_or(Language::PlainText);
        Document {
            path,
            label: None,
            text,
            version: 1,
            saved_version: 1,
            language,
            highlights: Derived::default(),
            diagnostics: Derived::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            pending_ts_edits: Vec::new(),
            lsp_open: false,
            lsp_dirty: false,
            segments: Vec::new(),
            read_only: false,
        }
    }

    /// A document built out of something a server said, rather than read from
    /// disk: several grammars, no file, and read-only. Everything else about it
    /// is an ordinary document, which is the point — it highlights, scrolls and
    /// selects through exactly the same code.
    pub fn composed(
        title: String,
        text: Rope,
        language: Language,
        segments: Vec<crate::syntax::Segment>,
    ) -> Self {
        Document {
            language,
            segments,
            read_only: true,
            label: Some(title),
            ..Document::new(None, text)
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.version != self.saved_version
    }

    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .or_else(|| self.label.clone())
            .unwrap_or_else(|| "untitled".to_string())
    }

    pub fn len_chars(&self) -> usize {
        self.text.len_chars()
    }

    pub fn len_lines(&self) -> usize {
        self.text.len_lines()
    }

    /// (row, byte column) — tree-sitter's coordinate system.
    pub fn point(&self, char_idx: usize) -> (usize, usize) {
        let row = self.text.char_to_line(char_idx);
        let line_start = self.text.line_to_char(row);
        let col = self.text.char_to_byte(char_idx) - self.text.char_to_byte(line_start);
        (row, col)
    }

    /// Convert an LSP (line, UTF-16 column) back to a character index, clamped.
    pub fn char_of_lsp(&self, line: usize, u16_col: usize) -> usize {
        let line = line.min(self.text.len_lines().saturating_sub(1));
        let line_start = self.text.line_to_char(line);
        let line_end = line_start + self.text.line(line).len_chars();
        let target = self.text.char_to_utf16_cu(line_start) + u16_col;
        let clamped = target.min(self.text.len_utf16_cu());
        self.text.utf16_cu_to_char(clamped).clamp(line_start, line_end)
    }

    /// Inverse of [`Document::char_of_lsp`]: what a server calls a position.
    pub fn lsp_position(&self, char_idx: usize) -> (usize, usize) {
        let idx = char_idx.min(self.len_chars());
        let line = self.text.char_to_line(idx);
        let line_start = self.text.line_to_char(line);
        (
            line,
            self.text.char_to_utf16_cu(idx) - self.text.char_to_utf16_cu(line_start),
        )
    }

    /// Character range of a line, excluding its trailing newline.
    pub fn line_range(&self, line: usize) -> (usize, usize) {
        if line >= self.text.len_lines() {
            let e = self.text.len_chars();
            return (e, e);
        }
        let start = self.text.line_to_char(line);
        let slice = self.text.line(line);
        let mut end = start + slice.len_chars();
        // Trim the line terminator.
        let mut chars = slice.chars_at(slice.len_chars());
        if let Some('\n') = chars.prev() {
            end -= 1;
            if let Some('\r') = chars.prev() {
                end -= 1;
            }
        }
        (start, end)
    }

    /// Apply one splice, returning the tree-sitter edit describing it.
    ///
    /// Old-side coordinates must be read before mutating, new-side after.
    pub fn apply_edit(&mut self, edit: &Edit) -> TsEdit {
        let start = edit.start.min(self.text.len_chars());
        let removed_chars = edit.removed.chars().count();
        let old_end = (start + removed_chars).min(self.text.len_chars());

        let start_byte = self.text.char_to_byte(start);
        let start_point = self.point(start);
        let old_end_byte = self.text.char_to_byte(old_end);
        let old_end_point = self.point(old_end);

        if old_end > start {
            self.text.remove(start..old_end);
        }
        if !edit.inserted.is_empty() {
            self.text.insert(start, &edit.inserted);
        }

        let new_end = start + edit.inserted.chars().count();
        let new_end_byte = self.text.char_to_byte(new_end);
        let new_end_point = self.point(new_end);

        self.version += 1;
        self.lsp_dirty = true;

        let ts = TsEdit {
            start_byte,
            old_end_byte,
            new_end_byte,
            start_point,
            old_end_point,
            new_end_point,
        };
        self.pending_ts_edits.push(ts);
        ts
    }

    /// Record a transaction whose edits were already applied. A multi-caret
    /// edit has to apply each caret's splice before the next caret's offsets
    /// can be read, so it applies as it goes and records at the end.
    pub fn record(&mut self, tx: Transaction) {
        self.undo.push(tx);
        self.redo.clear();
        // Bounded history — an editor left open for days must not grow forever.
        if self.undo.len() > 4096 {
            self.undo.drain(0..1024);
        }
    }

    /// Returns the carets to restore and the edits that were applied, in the
    /// order they ran — other views onto this document map their own carets
    /// through them.
    pub fn undo(&mut self) -> Option<(Vec<Caret>, Vec<Edit>)> {
        let tx = self.undo.pop()?;
        // Undoing runs the inverses backwards: the last edit applied is the
        // first one taken back, or the offsets underneath it have moved.
        let undone: Vec<Edit> = tx.edits.iter().rev().map(|e| e.inverse()).collect();
        for edit in &undone {
            self.apply_edit(edit);
        }
        let carets = tx.before.clone();
        self.redo.push(tx);
        Some((carets, undone))
    }

    pub fn redo(&mut self) -> Option<(Vec<Caret>, Vec<Edit>)> {
        let tx = self.redo.pop()?;
        for edit in &tx.edits {
            self.apply_edit(edit);
        }
        let carets = tx.after.clone();
        let edits = tx.edits.clone();
        self.undo.push(tx);
        Some((carets, edits))
    }
}
